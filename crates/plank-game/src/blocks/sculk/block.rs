//! The sculk block (M11c2 SC): vanilla's `SculkBlock`.
//!
//! A sculk block under a charge cursor spends the cursor's charge on growth: in
//! [`SculkBlockBehaviour::attempt_use_charge`], one `nextInt(chargeDecayRate)` decides whether
//! the step does anything at all; outside the catalyst's no-growth radius and with room above,
//! one `nextInt(growthSpawnCost)` decides whether a growth (a sculk sensor, or one in eleven a
//! shrieker) is placed on top; otherwise another `nextInt(additionalDecayRate)` decides between
//! keeping the charge and losing part of it.

use plank_types::BlockPos;

use crate::blocks::families::state;
use crate::blocks::sculk::{
    ChargeCursor, SCULK_SENSOR, SCULK_SHRIEKER, SHRIEKER_PLACEMENT_RATE, SculkBehaviour,
    SculkSpreader, decay_penalty, dist_sqr, relative,
};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction};

/// `SculkBlock.GROWTH_INHIBITOR_RANGE`.
pub const GROWTH_INHIBITOR_RANGE: i32 = 4;

/// `SculkBlock`'s [`SculkBehaviour`].
pub struct SculkBlockBehaviour;

impl SculkBehaviour for SculkBlockBehaviour {
    fn attempt_use_charge(
        &self,
        cursor: &ChargeCursor,
        world: &mut dyn BlockWorld,
        origin_pos: BlockPos,
        random: &mut LegacyRandom,
        spreader: &SculkSpreader,
        spread_veins: bool,
    ) -> i32 {
        let _ = spread_veins;
        let charge = cursor.charge;
        if charge == 0 || random.next_int_bounded(spreader.charge_decay_rate) != 0 {
            return charge;
        }
        let charge_pos = cursor.pos;
        let close_to_catalyst = dist_sqr(charge_pos, origin_pos)
            < spreader.no_growth_radius * spreader.no_growth_radius;
        if !close_to_catalyst && can_place_growth(world.as_dyn(), charge_pos) {
            let xp_per_growth = spreader.growth_spawn_cost;
            if random.next_int_bounded(xp_per_growth) < charge {
                let growth_pos = relative(charge_pos, Direction::Up);
                let growth_state = random_growth_state(
                    world,
                    growth_pos,
                    random,
                    spreader.is_world_generation,
                    spreader.can_place_shriekers,
                );
                world.set_block_default(growth_pos, growth_state, UpdateFlags::ALL);
                play_place_sound(world, growth_state, charge_pos);
            }
            return (charge - xp_per_growth).max(0);
        }
        if random.next_int_bounded(spreader.additional_decay_rate) != 0 {
            charge
        } else if close_to_catalyst {
            charge - 1
        } else {
            charge - decay_penalty(spreader, charge_pos, origin_pos, charge)
        }
    }

    fn can_change_block_state_on_spread(&self) -> bool {
        false
    }
}

/// `SculkBlock.canPlaceGrowth`: room above (air, or water) and at most two growth inhibitors
/// around.
fn can_place_growth(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let above = relative(pos, Direction::Up);
    let above_state = world.state(above);
    let open = state::is_air(above_state)
        || (state::name(above_state) == "minecraft:water" && state::is_water(above_state));
    if !open {
        return false;
    }
    let mut inhibitors = 0;
    for x in -GROWTH_INHIBITOR_RANGE..=GROWTH_INHIBITOR_RANGE {
        for y in 0..=2 {
            for z in -GROWTH_INHIBITOR_RANGE..=GROWTH_INHIBITOR_RANGE {
                let at = BlockPos::new(pos.x + x, pos.y + y, pos.z + z);
                if state::in_static_tag(world.state(at), "minecraft:sculk_growth_inhibitors") {
                    inhibitors += 1;
                    if inhibitors >= 3 {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// `SculkBlock.getRandomGrowthState`: one in [`SHRIEKER_PLACEMENT_RATE`] is a shrieker (its
/// `can_summon` set for world generation), the rest sensors; waterlogged where the position
/// holds a fluid.
fn random_growth_state(
    world: &dyn BlockWorld,
    pos: BlockPos,
    random: &mut LegacyRandom,
    is_world_gen: bool,
    can_place_shriekers: bool,
) -> u16 {
    // 26.4 short-circuits the roll when shriekers are off (the world-generation spreader),
    // so that draw disappears; 26.3 always draws.
    let shrieker_roll = if can_place_shriekers
        || plank_data::game_data::current() != plank_data::GameVersion::V26_4
    {
        random.next_int_bounded(SHRIEKER_PLACEMENT_RATE) == 0
    } else {
        false
    };
    let mut growth = if shrieker_roll {
        let shrieker = plank_data::default_state!(SCULK_SHRIEKER).unwrap_or(0);
        state::with_bool(shrieker, "can_summon", is_world_gen)
    } else {
        plank_data::default_state!(SCULK_SENSOR).unwrap_or(0)
    };
    if state::has(growth, "waterlogged") && !state::fluid_empty(world.state(pos)) {
        growth = state::with_bool(growth, "waterlogged", true);
    }
    growth
}

/// The block's place sound at `pos` (`level.playSound(null, pos, getPlaceSound(), BLOCKS, 1, 1)`).
fn play_place_sound(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(sound_type) =
        plank_data::physics::state(state).map(plank_data::physics::StatePhysics::sound_type)
    else {
        return;
    };
    // 26.4's block sound sets have optional events: a missing place event plays nothing.
    let Some(place) = sound_type.place_event() else {
        return;
    };
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::Sound {
            sound: place,
            source: crate::world::events::SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    #[test]
    fn growth_needs_room_and_few_inhibitors() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        assert!(can_place_growth(&world, pos)); // air above
        world.put(p(0, 1, 0), s("stone"));
        assert!(!can_place_growth(&world, pos));
        world.put(p(0, 1, 0), s("water"));
        assert!(can_place_growth(&world, pos));
        // Two inhibitors are fine, three are not.
        world.put(p(2, 0, 2), s("sculk_sensor"));
        world.put(p(-2, 0, -2), s("sculk_sensor"));
        assert!(can_place_growth(&world, pos));
        world.put(p(3, 2, 3), s("sculk_shrieker"));
        assert!(!can_place_growth(&world, pos));
    }

    #[test]
    fn growth_rate_is_one_in_eleven_and_waterlogs() {
        let mut world = MemoryWorld::new();
        let mut random = LegacyRandom::new(0);
        let mut shriekers = 0;
        for _ in 0..110 {
            let growth = random_growth_state(&world, p(0, 1, 0), &mut random, false, true);
            if state::name(growth) == SCULK_SHRIEKER {
                shriekers += 1;
                assert!(!state::get_bool(growth, "can_summon"));
            }
        }
        assert!(shriekers > 0);
        // A fluid above waterlogs the growth.
        world.put(p(0, 1, 0), s("water"));
        let growth = random_growth_state(&world, p(0, 1, 0), &mut random, false, true);
        assert!(state::get_bool(growth, "waterlogged"));
        // World generation lets a shrieker summon.
        let shrieker = state::with_bool(
            state::default_of(SCULK_SHRIEKER).unwrap(),
            "can_summon",
            true,
        );
        assert!(state::get_bool(shrieker, "can_summon"));
    }

    /// MV-B2: the 26.4 world-generation spreader places no shriekers and draws no roll for
    /// them; 26.3 still draws it, and the catalyst's spreader still places them in 26.4.
    #[test]
    fn mv_b2_worldgen_spreader_places_no_shriekers_in_26_4() {
        use plank_data::{GameVersion, game_data};

        let world = MemoryWorld::new();
        let mut random = LegacyRandom::new(0);
        let before = random.clone();
        let mut shriekers = 0;
        for _ in 0..110 {
            if state::name(random_growth_state(
                &world,
                p(0, 1, 0),
                &mut random,
                true,
                false,
            )) == SCULK_SHRIEKER
            {
                shriekers += 1;
            }
        }
        assert!(shriekers > 0, "26.3 draws the roll for world generation");
        assert_ne!(random, before);

        game_data::with_version(GameVersion::V26_4, || {
            let mut random = LegacyRandom::new(0);
            let before = random.clone();
            for _ in 0..110 {
                let growth = random_growth_state(&world, p(0, 1, 0), &mut random, true, false);
                assert_eq!(state::name(growth), SCULK_SENSOR);
            }
            assert_eq!(random, before, "26.4 draws no shrieker roll");
            let mut random = LegacyRandom::new(0);
            let mut shriekers = 0;
            for _ in 0..110 {
                if state::name(random_growth_state(
                    &world,
                    p(0, 1, 0),
                    &mut random,
                    false,
                    true,
                )) == SCULK_SHRIEKER
                {
                    shriekers += 1;
                }
            }
            assert!(
                shriekers > 0,
                "the catalyst's spreader still places shriekers"
            );
        });
    }

    #[test]
    fn close_to_the_catalyst_loses_one_charge() {
        let mut world = MemoryWorld::new();
        let spreader = SculkSpreader::level();
        let cursor = ChargeCursor::new(p(0, 0, 0), 500);
        let mut random = LegacyRandom::new(1);
        // Within 4 blocks: one charge is lost when the extra decay hits.
        let mut decayed = false;
        for _ in 0..40 {
            let cursor = cursor.clone();
            let charge = SculkBlockBehaviour.attempt_use_charge(
                &cursor,
                &mut world,
                p(0, 0, 0),
                &mut random,
                &spreader,
                true,
            );
            if charge == 499 {
                decayed = true;
                break;
            }
        }
        assert!(decayed);
    }
}
