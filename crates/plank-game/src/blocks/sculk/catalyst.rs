//! The sculk catalyst (M11c2 SC): vanilla's `SculkCatalystBlock`.
//!
//! The catalyst's block entity keeps a [`SculkSpreader`](crate::blocks::sculk::SculkSpreader)
//! and a listener for `entity_die` (see [`crate::block_entity::sculk`]). The block itself only
//! owns the `bloom` pulse: [`bloom`] turns it on for 8 ticks, with its soul particles and its
//! sound, and [`tick`] turns it off.

use plank_types::BlockPos;

use crate::blocks::families::state;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::BlockWorld;
use crate::world::events::{Particle, SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::ticks::schedule_block_tick;

/// `SculkCatalystBlockEntity.CatalystListener.PULSE_TICKS`.
pub const PULSE_TICKS: i32 = 8;

/// The `minecraft:particle_type` id of `minecraft:sculk_soul`.
fn sculk_soul() -> u32 {
    plank_data::registry::static_registry("minecraft:particle_type")
        .and_then(|registry| registry.id_of("minecraft:sculk_soul"))
        .unwrap_or(0)
}

/// `SculkCatalystBlock.tick`: the bloom pulse ends.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if state::get_bool(state, "bloom") {
        world.set_block_default(
            pos,
            state::with_bool(state, "bloom", false),
            UpdateFlags::ALL,
        );
    }
}

/// `CatalystListener.bloom`: the bloom state, its 8-tick tick, the soul particles and the
/// sound with a drawn pitch.
pub fn bloom(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, random: &mut LegacyRandom) {
    let bloomed = state::with_bool(state, "bloom", true);
    world.set_block_default(pos, bloomed, UpdateFlags::ALL);
    schedule_block_tick(world, pos, bloomed, PULSE_TICKS);
    world.context().events.push(WorldEvent::Particles {
        particle: Particle::Simple(sculk_soul()),
        override_limiter: false,
        always_show: false,
        pos: [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.15,
            f64::from(pos.z) + 0.5,
        ],
        dist: [0.2, 0.0, 0.2],
        max_speed: [0.0; 3],
        count: 2,
    });
    let pitch = 0.6 + random.next_float() * 0.4;
    if let Some(sound) = crate::blocks::sign::sound_id("minecraft:block.sculk_catalyst.bloom") {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 2.0,
            pitch,
            except: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn catalyst(o: bool) -> u16 {
        plank_data::blocks::block("minecraft:sculk_catalyst")
            .unwrap()
            .state_with(&[("bloom", if o { "true" } else { "false" })])
            .unwrap()
    }

    #[test]
    fn bloom_sets_the_state_and_the_pulse_ends() {
        let mut world = MemoryWorld::new();
        world.set_game_time(5);
        let pos = BlockPos::new(1, 2, 3);
        world.put(pos, catalyst(false));
        let mut random = LegacyRandom::new(3);
        bloom(&mut world, pos, catalyst(false), &mut random);
        assert_eq!(world.state(pos), catalyst(true));
        let events: Vec<WorldEvent> = world.context().events.drain().collect();
        assert!(matches!(events[0], WorldEvent::Particles { count: 2, .. }));
        assert!(matches!(events[1], WorldEvent::Sound { volume: 2.0, .. }));
        tick(&mut world, catalyst(true), pos);
        assert_eq!(world.state(pos), catalyst(false));
    }
}
