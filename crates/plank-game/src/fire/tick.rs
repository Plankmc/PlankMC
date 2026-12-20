//! Fire's scheduled tick (design D20; package FI, GR §1.9), with every draw from the level
//! random in vanilla's order:
//!
//! 1. re-schedule (30 + `nextInt(10)`), always first;
//! 2. the player gate ([`can_spread_fire_around`]): nothing more without it;
//! 3. fire that cannot survive is removed, and the tick goes on with the old state (an age
//!    change below writes the fire back invisibly, whose `onPlace` removes it again and draws
//!    a tick delay; the fuel check then finds nothing and stops);
//! 4. `infiniburn`: the block below is in the dimension type's tag;
//! 5. not infiniburn, raining, rain at the fire or one of its four sides
//!    ([`is_raining_at`]) and `nextFloat() < 0.2 + age × 0.03` → removed, nothing more;
//! 6. age += `nextInt(3) / 2` (at most 15), written with [`UpdateFlags::NONE`] (no packet);
//! 7. not infiniburn: without a neighbour that burns, removed when the block below has no
//!    sturdy top or the (old) age is above 3, and nothing more; at age 15, one in four and a
//!    block below that does not burn → removed, nothing more;
//! 8. burn-out of the neighbours east, west, down, up, north, south with chance bases 300,
//!    300, 250, 250, 300, 300 (−50 each with `gameplay/increased_fire_burnout` at the fire):
//!    `nextInt(base) < burn odds` → with `nextInt(age + 10) < 5` and no rain there, fire of
//!    age + `nextInt(5) / 4` (the placement state there), else the block is removed (a burnt
//!    TNT is not removed here); a burnt **TNT**'s cell is then removed and the TNT primed, so
//!    it always ends as air (Paper; M10 design D18: no owner, refused when `tnt_explodes` is
//!    false);
//! 9. spread over x −1..1, z −1..1, y −1..4 (that nesting, the fire itself skipped) with rate
//!    100, plus 100 per block above 1: an air position's odds are (the highest ignite odds of
//!    its six neighbours + 40 + difficulty × 7) / (age + 30), halved with increased burnout;
//!    with odds above 0, `nextInt(rate) <= odds` and no rain near it, fire of age +
//!    `nextInt(5) / 4` (the placement state there) is set with flags 3.
//!
//! The age used in steps 7–9 is the age the fire had when the tick started.

use plank_data::shapes::Face;
use plank_types::BlockPos;

use super::{FIRE_TICK_DELAY, FIRE_TICK_SPREAD, MAX_AGE, burn_odds, can_burn, ignite_odds, place};
use crate::blocks::families::state::{self, get_int, in_tag, with_int};
use crate::environment::attributes;
use crate::loot::random::RandomSource;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::schedule_block_tick;
use crate::world::weather::is_raining_at;
use crate::world::{BlockWorld, Direction, can_spread_fire_around, relative, remove_block};

/// The burn-out neighbours in vanilla's order, with their chance bases.
pub const BURN_OUT: [(Direction, i32); 6] = [
    (Direction::East, 300),
    (Direction::West, 300),
    (Direction::Down, 250),
    (Direction::Up, 250),
    (Direction::North, 300),
    (Direction::South, 300),
];
/// What `gameplay/increased_fire_burnout` takes off each burn-out chance base.
pub const BURNOUT_BASE_CUT: i32 = 50;

/// The burn-out chance base towards a neighbour whose plain base is `base`.
pub const fn burn_out_chance(base: i32, increased_burnout: bool) -> i32 {
    if increased_burnout {
        base - BURNOUT_BASE_CUT
    } else {
        base
    }
}

/// The rain extinguish chance of fire of `age` (`0.2F + age * 0.03F`, in `float`).
pub fn extinguish_chance(age: i32) -> f32 {
    // Ages are 0..=15.
    #[allow(clippy::cast_precision_loss)]
    let age = age as f32;
    0.2 + age * 0.03
}

/// The spread rate at height offset `dy` (−1..4): 100, plus 100 per block above 1.
pub const fn spread_rate(dy: i32) -> i32 {
    if dy > 1 { 100 + (dy - 1) * 100 } else { 100 }
}

/// The spread odds of an air position whose neighbours' highest ignite odds are
/// `max_ignite`, around fire of `age`, at difficulty id `difficulty`; halved with increased
/// burnout. Fire spreads there when the odds are above 0 and `nextInt(rate) <= odds`.
pub const fn spread_odds(
    max_ignite: i32,
    difficulty: i32,
    age: i32,
    increased_burnout: bool,
) -> i32 {
    let odds = (max_ignite + 40 + difficulty * 7) / (age + 30);
    if increased_burnout { odds / 2 } else { odds }
}

/// The level random.
fn random(world: &mut dyn BlockWorld) -> &mut dyn RandomSource {
    &mut world.context().random
}

/// `FireBlock.isNearRain`: rain at `pos` or one of its four sides (west, east, north, south).
pub fn is_near_rain(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    is_raining_at(world, pos)
        || [
            Direction::West,
            Direction::East,
            Direction::North,
            Direction::South,
        ]
        .into_iter()
        .any(|direction| is_raining_at(world, relative(pos, direction)))
}

/// `FireBlock.getIgniteOdds(level, pos)`: 0 unless `pos` is air, else the highest ignite odds
/// of its six neighbours.
pub fn ignite_odds_at(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    if !state::is_air(world.state(pos)) {
        return 0;
    }
    Face::ALL
        .iter()
        .map(|&direction| ignite_odds(world.state(relative(pos, direction))))
        .max()
        .unwrap_or(0)
}

/// The scheduled tick of fire; see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let delay = FIRE_TICK_DELAY + random(world).next_int_bounded(FIRE_TICK_SPREAD);
    schedule_block_tick(world, pos, state, delay);
    if !can_spread_fire_around(world.as_dyn(), pos) {
        return;
    }
    if !place::can_survive(world.as_dyn(), state, pos) {
        remove_block(world, pos, false);
    }
    let below_pos = relative(pos, Direction::Down);
    let infiniburn = in_tag(
        world.state(below_pos),
        world.context_ref().environment.infiniburn,
    );
    let age = get_int(state, "age").unwrap_or(0);
    let raining = world.context_ref().environment.raining;
    if !infiniburn
        && raining
        && is_near_rain(world.as_dyn(), pos)
        && random(world).next_float() < extinguish_chance(age)
    {
        remove_block(world, pos, false);
        return;
    }
    let new_age = (age + random(world).next_int_bounded(3) / 2).min(MAX_AGE);
    if new_age != age {
        world.set_block_default(pos, with_int(state, "age", new_age), UpdateFlags::NONE);
    }
    if !infiniburn {
        if !place::is_valid_fire_location(world.as_dyn(), pos) {
            if !state::sturdy(world.state(below_pos), Face::Up) || age > 3 {
                remove_block(world, pos, false);
            }
            return;
        }
        if age == MAX_AGE
            && random(world).next_int_bounded(4) == 0
            && !can_burn(world.state(below_pos))
        {
            remove_block(world, pos, false);
            return;
        }
    }
    let increased_burnout = attributes::increased_fire_burnout(world.as_dyn(), pos);
    for (direction, base) in BURN_OUT {
        let chance = burn_out_chance(base, increased_burnout);
        check_burn_out(world, relative(pos, direction), chance, age);
    }
    spread(world, pos, age, increased_burnout);
}

/// `FireBlock.checkBurnOut(level, pos, chance, random, age)` (step 8), as Paper runs it: a
/// burnt TNT is not removed on the non-fire branch, and the cell is removed (air) after the
/// replacement and before priming, so it always ends as air even when the fire branch just
/// placed fire there (M10 design D18).
pub(crate) fn check_burn_out(world: &mut dyn BlockWorld, pos: BlockPos, chance: i32, age: i32) {
    let odds = burn_odds(world.state(pos));
    if random(world).next_int_bounded(chance) >= odds {
        return;
    }
    let old = world.state(pos);
    let is_tnt = state::name(old) == "minecraft:tnt";
    if random(world).next_int_bounded(age + 10) < 5 && !is_raining_at(world.as_dyn(), pos) {
        let new_age = (age + random(world).next_int_bounded(5) / 4).min(MAX_AGE);
        let fire = place::state_with_age(world.as_dyn(), pos, new_age);
        world.set_block_default(pos, fire, UpdateFlags::ALL);
    } else if !is_tnt {
        remove_block(world, pos, false);
    }
    if is_tnt {
        remove_block(world, pos, false);
        crate::entity::tnt::prime(world, pos, None);
    }
}

/// Step 9: the spread over the 3×3×6 box.
fn spread(world: &mut dyn BlockWorld, pos: BlockPos, age: i32, increased_burnout: bool) {
    let difficulty = world.context_ref().environment.difficulty;
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in -1..=4 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                let target = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                let max_ignite = ignite_odds_at(world.as_dyn(), target);
                if max_ignite <= 0 {
                    continue;
                }
                let odds = spread_odds(max_ignite, difficulty, age, increased_burnout);
                if odds > 0
                    && random(world).next_int_bounded(spread_rate(dy)) <= odds
                    && (!world.context_ref().environment.raining
                        || !is_near_rain(world.as_dyn(), target))
                {
                    let spread_age = (age + random(world).next_int_bounded(5) / 4).min(MAX_AGE);
                    // Paper writes only where there is no fire yet: the target is air here.
                    let fire = place::state_with_age(world.as_dyn(), target, spread_age);
                    world.set_block_default(target, fire, UpdateFlags::ALL);
                }
            }
        }
    }
}
