//! Random positions (M11a design §5 NV): `DefaultRandomPos`, `LandRandomPos`, `RandomPos` and
//! `GoalUtils`, with their `E` draws in vanilla's order.
//!
//! Every search makes 10 attempts. An attempt draws a direction (three `nextInt`: x, y, z in
//! `[-h, h]`, `[-v, v]`, `[-h, h]`; or, within an angle of a direction, a `nextFloat` angle, a
//! `nextDouble` distance and, when the offset stays within `h`, a `nextInt` height), then, for
//! a mob with a home and `h > 1`, two `nextDouble` pulling the offset towards the home. The
//! candidate is refused outside the build height, outside the home (when the mob is close to
//! its home), on an unstable destination, or (default) on a block with a malus; the land
//! variant lifts it out of solid blocks and refuses water or a malus there. The best candidate
//! by the mob's walk target value wins (the first of equal values), at its bottom centre.

use plank_types::{BlockPos, Vec3};

use super::Navigator;
use super::navigation::{bottom_center, closer_to_center_than, containing, water_at};
use super::path::context::PathfindingContext;
use super::path::evaluator::walk::WalkNodeEvaluator;
use super::path::types::PathType;
use crate::entity::mob::MobCtx;
use crate::world::BlockWorld;

/// `RANDOM_POS_ATTEMPTS`.
const ATTEMPTS: usize = 10;
/// `Mth.SQRT_OF_TWO` (a float).
const SQRT_OF_TWO: f32 = std::f32::consts::SQRT_2;
/// `(float) (Math.PI / 2)`.
#[allow(clippy::cast_possible_truncation, reason = "vanilla's float constant")]
const HALF_PI_F: f32 = std::f64::consts::FRAC_PI_2 as f32;

// ---------------------------------------------------------------------------------------------
// The mob's facts
// ---------------------------------------------------------------------------------------------

/// `getLightLevelDependentMagicValue(pos)`: the light curve, lifted by the dimension's ambient
/// light (the nether 0.1, the end 0.25).
pub fn light_magic_value(world: &dyn BlockWorld, pos: BlockPos) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a light level")]
    let v = crate::world::light::max_local_raw_brightness(world, pos) as f32 / 15.0;
    let curved = v / (4.0 - 3.0 * v);
    let ambient = match world.context_ref().environment.dimension {
        "minecraft:the_nether" => 0.1,
        "minecraft:the_end" => 0.25,
        _ => 0.0,
    };
    curved + ambient * (1.0 - curved)
}

/// `getPathfindingCostFromLightLevels(pos)`: the light magic value less 0.5.
pub fn light_cost(world: &dyn BlockWorld, pos: BlockPos) -> f32 {
    light_magic_value(world, pos) - 0.5
}

/// `getWalkTargetValue(pos)`: monsters prefer the dark (minus the light cost), animals grass
/// (10 over a grass block) and then light; other mobs value every position at 0.
pub fn walk_target_value(cx: &MobCtx<'_>, pos: BlockPos) -> f32 {
    // M11c1 HG: the hoglin's own (its repellent, crimson nylium).
    if let Some(value) = crate::entity::mob::kinds::hoglin::walk_target_value(cx, pos) {
        return value;
    }
    // M11c1 GS: the guardians' (10 plus the light cost in water).
    if let Some(value) = crate::entity::mob::kinds::guardian::walk_target_value(cx, pos) {
        return value;
    }
    // M11c1 NF: the strider's (lava 10, else 0, or unreachable while in lava).
    if let Some(value) = crate::entity::mob::kinds::strider::walk_target_value(cx, pos) {
        return value;
    }
    // M11d TT: the turtle's (water 10 unless going home, sand 10, else the light cost).
    if let Some(value) = crate::entity::mob::kinds::turtle::walk_target_value(cx, pos) {
        return value;
    }
    // M11d BE: the bee's (air 10, everything else 0).
    if let Some(value) = crate::entity::mob::kinds::bee::walk_target_value(cx, pos) {
        return value;
    }
    let world = cx.world.as_dyn();
    let species = &cx.mob().species;
    // ES: the enderman's `getWalkTargetValue` is 0; the cubes are no `Animal`.
    if matches!(species, crate::entity::mob::species::Species::Enderman(_))
        || species.cube().is_some()
    {
        0.0
    } else if species.is_monster() {
        -light_cost(world, pos)
    } else if species.is_ageable() {
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        let grass = plank_data::blocks::block_of_state(world.state(below))
            .is_some_and(|block| block.name == "minecraft:grass_block");
        if grass { 10.0 } else { light_cost(world, pos) }
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------------------------
// GoalUtils
// ---------------------------------------------------------------------------------------------

/// `GoalUtils.mobRestricted(mob, h)`: the mob has a home and is within its radius plus `h`
/// plus 1 of its centre.
pub fn mob_restricted(cx: &MobCtx<'_>, h: f64) -> bool {
    cx.mob().mob.home.is_some_and(|(home, radius)| {
        closer_to_center_than(home, cx.base().pos, f64::from(radius) + h + 1.0)
    })
}

/// `Mob.isWithinHome(pos)`.
pub fn is_within_home(cx: &MobCtx<'_>, pos: BlockPos) -> bool {
    cx.mob().mob.home.is_none_or(|(home, radius)| {
        let (dx, dy, dz) = (
            f64::from(home.x - pos.x),
            f64::from(home.y - pos.y),
            f64::from(home.z - pos.z),
        );
        let r = f64::from(radius);
        dx * dx + dy * dy + dz * dz < r * r
    })
}

/// `GoalUtils.isOutsideLimits(pos)`: outside the build height.
pub fn is_outside_limits(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    pos.y < world.min_y() || pos.y >= world.min_y() + world.height()
}

/// `getPathTypeStatic(mob, pos)` through the level's path type cache.
pub fn static_path_type(world: &mut dyn BlockWorld, mob_pos: BlockPos, pos: BlockPos) -> PathType {
    let mut cache = std::mem::take(&mut world.context().path_cache);
    let path_type = {
        let mut cx = PathfindingContext {
            world: world.as_dyn(),
            cache: &mut cache,
            mob_pos,
        };
        WalkNodeEvaluator::static_path_type(&mut cx, pos.x, pos.y, pos.z)
    };
    world.context().path_cache = cache;
    path_type
}

/// `GoalUtils.hasMalus(mob, pos)`: the mob's malus for the static type at `pos` is not 0.
pub fn has_malus(cx: &mut MobCtx<'_>, nav: &dyn Navigator, pos: BlockPos) -> bool {
    let mob_pos = cx.base().block_pos();
    nav.malus(static_path_type(cx.world, mob_pos, pos)) != 0.0
}

/// `GoalUtils.isSolid(mob, pos)` (the legacy solid flag).
pub fn is_solid(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    plank_data::physics::state(world.state(pos)).is_some_and(|p| p.solid)
}

// ---------------------------------------------------------------------------------------------
// RandomPos
// ---------------------------------------------------------------------------------------------

/// `RandomPos.generateRandomDirection(random, h, v)`.
pub fn random_direction(cx: &mut MobCtx<'_>, h: i32, v: i32) -> BlockPos {
    let random = cx.e();
    let dx = random.next_int(2 * h + 1) - h;
    let dy = random.next_int(2 * v + 1) - v;
    let dz = random.next_int(2 * h + 1) - h;
    BlockPos::new(dx, dy, dz)
}

/// `RandomPos.generateRandomDirectionWithinRadians(random, min, max, v, flyingHeight, xDir,
/// zDir, maxRadians)`: `None` when the offset leaves the `max` square.
#[allow(clippy::too_many_arguments, reason = "vanilla's parameter list")]
pub fn random_direction_within_radians(
    cx: &mut MobCtx<'_>,
    nearest_range: f64,
    farthest_range: f64,
    vertical_span: i32,
    lift: i32,
    facing_x: f64,
    facing_z: f64,
    turn_limit: f64,
) -> Option<BlockPos> {
    // Draw order matters: the float turn draw comes first, then the double
    // reach draw, and the integer height draw happens only once both
    // projections are known to stay inside the farthest square. The centre
    // heading itself carries no draw, so it is worked out between the turn
    // draw and the angle arithmetic without changing that arithmetic.
    let random = cx.e();
    let turn_fraction = random.next_float();
    let heading_centre = crate::util::mth::atan2(facing_z, facing_x) - f64::from(HALF_PI_F);
    let turned_angle = heading_centre + f64::from(2.0 * turn_fraction - 1.0) * turn_limit;
    let rooted_reach = random.next_double().sqrt();
    let reach =
        (nearest_range + rooted_reach * (farthest_range - nearest_range)) * f64::from(SQRT_OF_TWO);
    let eastward_offset = -reach * turned_angle.sin();
    let southward_offset = reach * turned_angle.cos();
    let beyond_farthest = |offset: f64| offset.abs() > farthest_range;
    if beyond_farthest(eastward_offset) || beyond_farthest(southward_offset) {
        None
    } else {
        // The height draw belongs here: it is spent only on an offset that
        // stayed inside the square, never on one that was refused.
        let height_offset = random.next_int(2 * vertical_span + 1) - vertical_span + lift;
        Some(containing(Vec3::new(
            eastward_offset,
            f64::from(height_offset),
            southward_offset,
        )))
    }
}

/// `RandomPos.moveUpOutOfSolid(pos, maxY, solid)`.
pub fn move_up_out_of_solid(
    pos: BlockPos,
    max_y: i32,
    solid: impl Fn(BlockPos) -> bool,
) -> BlockPos {
    if !solid(pos) {
        return pos;
    }
    let mut y = pos.y + 1;
    while y <= max_y && solid(BlockPos::new(pos.x, y, pos.z)) {
        y += 1;
    }
    BlockPos::new(pos.x, y, pos.z)
}

/// `RandomPos.generateRandomPosTowardDirection(mob, xzDist, random, direction)`: the
/// direction from the mob, pulled towards its home by two draws when it has one and
/// `xz_dist > 1`.
pub fn pos_toward_direction(cx: &mut MobCtx<'_>, reach: f64, heading: BlockPos) -> BlockPos {
    let mob_pos = cx.base().pos;
    let mob_x = mob_pos.x;
    let mob_z = mob_pos.z;
    let mut east_offset = f64::from(heading.x);
    let mut south_offset = f64::from(heading.z);
    if let Some((home_base, _home_radius)) = cx.mob().mob.home
        && reach > 1.0
    {
        // Draw order matters: the east pull draws before the south pull,
        // and only inside this gate. A mob strictly past the home
        // coordinate on an axis is pulled back; otherwise it is pulled
        // forward on that axis.
        let mut pull_toward_home = |mob_coord: f64, home_coord: i32, offset: &mut f64| {
            let pull_amount = cx.e().next_double() * reach / 2.0;
            if mob_coord > f64::from(home_coord) {
                *offset -= pull_amount;
            } else {
                *offset += pull_amount;
            }
        };
        pull_toward_home(mob_x, home_base.x, &mut east_offset);
        pull_toward_home(mob_z, home_base.z, &mut south_offset);
    }
    containing(Vec3::new(
        east_offset + mob_pos.x,
        f64::from(heading.y) + mob_pos.y,
        south_offset + mob_pos.z,
    ))
}

/// `RandomPos.generateRandomPos(supplier, weight)`: 10 attempts, the best weight wins; a
/// weight of minus infinity never does.
pub fn generate_random_pos(
    cx: &mut MobCtx<'_>,
    mut supplier: impl FnMut(&mut MobCtx<'_>) -> Option<BlockPos>,
    weight: impl Fn(&MobCtx<'_>, BlockPos) -> f64,
) -> Option<Vec3> {
    let mut best: Option<(f64, BlockPos)> = None;
    for _ in 0..ATTEMPTS {
        if let Some(pos) = supplier(cx) {
            let value = weight(cx, pos);
            if value > best.map_or(f64::NEG_INFINITY, |(best_value, _)| best_value) {
                best = Some((value, pos));
            }
        }
    }
    best.map(|(_, pos)| bottom_center(pos))
}

fn walk_weight(cx: &MobCtx<'_>, pos: BlockPos) -> f64 {
    f64::from(walk_target_value(cx, pos))
}

// ---------------------------------------------------------------------------------------------
// DefaultRandomPos
// ---------------------------------------------------------------------------------------------

/// `DefaultRandomPos.generateRandomPosTowardDirection`: the candidate unless it is outside the
/// limits or the home, unstable, or has a malus.
fn default_candidate(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    h: i32,
    restrict: bool,
    direction: BlockPos,
) -> Option<BlockPos> {
    let pos = pos_toward_direction(cx, f64::from(h), direction);
    let refused = is_outside_limits(cx.world.as_dyn(), pos)
        || (restrict && !is_within_home(cx, pos))
        || !nav.is_stable_destination(cx, pos)
        || has_malus(cx, nav, pos);
    (!refused).then_some(pos)
}

/// `DefaultRandomPos.getPos(mob, h, v)`.
pub fn default_pos(cx: &mut MobCtx<'_>, nav: &dyn Navigator, h: i32, v: i32) -> Option<Vec3> {
    let restrict = mob_restricted(cx, f64::from(h));
    generate_random_pos(
        cx,
        |cx| {
            let direction = random_direction(cx, h, v);
            default_candidate(cx, nav, h, restrict, direction)
        },
        walk_weight,
    )
}

/// `DefaultRandomPos.getPosTowards(mob, h, v, towards, maxAngle)`.
pub fn default_pos_towards(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    h: i32,
    v: i32,
    towards: Vec3,
    max_angle: f64,
) -> Option<Vec3> {
    let pos = cx.base().pos;
    let (dx, dz) = (towards.x - pos.x, towards.z - pos.z);
    let restrict = mob_restricted(cx, f64::from(h));
    generate_random_pos(
        cx,
        |cx| {
            let direction =
                random_direction_within_radians(cx, 0.0, f64::from(h), v, 0, dx, dz, max_angle)?;
            default_candidate(cx, nav, h, restrict, direction)
        },
        walk_weight,
    )
}

/// `DefaultRandomPos.getPosAway(mob, h, v, away)`.
pub fn default_pos_away(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    h: i32,
    v: i32,
    away: Vec3,
) -> Option<Vec3> {
    let pos = cx.base().pos;
    let (dx, dz) = (pos.x - away.x, pos.z - away.z);
    let restrict = mob_restricted(cx, f64::from(h));
    generate_random_pos(
        cx,
        |cx| {
            let direction = random_direction_within_radians(
                cx,
                0.0,
                f64::from(h),
                v,
                0,
                dx,
                dz,
                f64::from(HALF_PI_F),
            )?;
            default_candidate(cx, nav, h, restrict, direction)
        },
        walk_weight,
    )
}

// ---------------------------------------------------------------------------------------------
// LandRandomPos
// ---------------------------------------------------------------------------------------------

/// `LandRandomPos.generateRandomPosTowardDirection`: the candidate unless it is outside the
/// limits or the home, or unstable.
pub fn land_candidate(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    h: f64,
    restrict: bool,
    direction: BlockPos,
) -> Option<BlockPos> {
    let pos = pos_toward_direction(cx, h, direction);
    let refused = is_outside_limits(cx.world.as_dyn(), pos)
        || (restrict && !is_within_home(cx, pos))
        || !nav.is_stable_destination(cx, pos);
    (!refused).then_some(pos)
}

/// `LandRandomPos.movePosUpOutOfSolid(mob, pos)`: lifted out of solid blocks; refused in
/// water or with a malus.
pub fn move_pos_up_out_of_solid(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    pos: BlockPos,
) -> Option<BlockPos> {
    let world = cx.world.as_dyn();
    let max_y = world.min_y() + world.height() - 1;
    let pos = move_up_out_of_solid(pos, max_y, |p| is_solid(world, p));
    let refused = water_at(cx.world.as_dyn(), pos) || has_malus(cx, nav, pos);
    (!refused).then_some(pos)
}

/// `LandRandomPos.getPos(mob, h, v, weight)`: ten attempts, the best weight wins (the
/// weight sees the world too: `GoToClosestVillage` weighs by village distance).
pub fn land_pos_with_weight(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    h: i32,
    v: i32,
    mut weight: impl FnMut(&mut MobCtx<'_>, BlockPos) -> f64,
) -> Option<Vec3> {
    let restrict = mob_restricted(cx, f64::from(h));
    let mut best: Option<(f64, BlockPos)> = None;
    for _ in 0..ATTEMPTS {
        let direction = random_direction(cx, h, v);
        let Some(pos) = land_candidate(cx, nav, f64::from(h), restrict, direction) else {
            continue;
        };
        let Some(pos) = move_pos_up_out_of_solid(cx, nav, pos) else {
            continue;
        };
        let value = weight(cx, pos);
        if value > best.map_or(f64::NEG_INFINITY, |(best_value, _)| best_value) {
            best = Some((value, pos));
        }
    }
    best.map(|(_, pos)| bottom_center(pos))
}

/// `LandRandomPos.getPos(mob, h, v)`.
pub fn land_pos(cx: &mut MobCtx<'_>, nav: &dyn Navigator, h: i32, v: i32) -> Option<Vec3> {
    let restrict = mob_restricted(cx, f64::from(h));
    generate_random_pos(
        cx,
        |cx| {
            let direction = random_direction(cx, h, v);
            let pos = land_candidate(cx, nav, f64::from(h), restrict, direction)?;
            move_pos_up_out_of_solid(cx, nav, pos)
        },
        walk_weight,
    )
}

/// `LandRandomPos.getPosInDirection(mob, min, max, v, dir, restrict)`.
fn land_pos_in_direction(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    (min_h, max_h): (f64, f64),
    v: i32,
    (dx, dz): (f64, f64),
    restrict: bool,
) -> Option<Vec3> {
    generate_random_pos(
        cx,
        |cx| {
            let direction = random_direction_within_radians(
                cx,
                min_h,
                max_h,
                v,
                0,
                dx,
                dz,
                f64::from(HALF_PI_F),
            )?;
            let pos = land_candidate(cx, nav, max_h, restrict, direction)?;
            move_pos_up_out_of_solid(cx, nav, pos)
        },
        walk_weight,
    )
}

/// `LandRandomPos.getPosTowards(mob, h, v, towards)`.
pub fn land_pos_towards(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    h: i32,
    v: i32,
    towards: Vec3,
) -> Option<Vec3> {
    let pos = cx.base().pos;
    let restrict = mob_restricted(cx, f64::from(h));
    land_pos_in_direction(
        cx,
        nav,
        (0.0, f64::from(h)),
        v,
        (towards.x - pos.x, towards.z - pos.z),
        restrict,
    )
}

/// `LandRandomPos.getPosAway(mob, min, max, v, away)`: a mob standing on `away` draws a
/// random direction first (two `nextDouble`).
pub fn land_pos_away(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    (min_h, max_h): (f64, f64),
    v: i32,
    away: Vec3,
) -> Option<Vec3> {
    let pos = cx.base().pos;
    let (mut dx, dy, mut dz) = (pos.x - away.x, pos.y - away.y, pos.z - away.z);
    if (dx * dx + dy * dy + dz * dz).sqrt() == 0.0 {
        let e = cx.e();
        dx = e.next_double() - 0.5;
        dz = e.next_double() - 0.5;
    }
    let restrict = mob_restricted(cx, max_h);
    land_pos_in_direction(cx, nav, (min_h, max_h), v, (dx, dz), restrict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::navigation::PathNavigation;
    use crate::entity::players::NoPlayers;
    use crate::util::java_random::JavaRandom;
    use crate::world::memory::MemoryWorld;

    fn st(name: &str) -> u16 {
        plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn floor_world() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in -16..16 {
            for z in -16..16 {
                world.put(BlockPos::new(x, 0, z), st("stone"));
            }
        }
        world
    }

    fn add(world: &mut MemoryWorld, name: &str) -> (i32, PathNavigation) {
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 1.0, 0.5));
        world.context().entities.get_mut(id).unwrap().base.on_ground = true;
        let type_id = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
        let nav = PathNavigation::for_type(
            type_id,
            crate::entity::ai::navigation::base_follow_range(type_id),
        );
        (id, nav)
    }

    fn run<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
        let mut players = NoPlayers;
        let mut mob = MobCtx {
            world,
            players: &mut players,
            id,
        };
        f(&mut mob)
    }

    #[test]
    fn default_pos_draws_three_ints_per_attempt_and_keeps_the_first_best() {
        let mut world = floor_world();
        let (id, nav) = add(&mut world, "zombie");
        world.seed_randoms(42, 0, 0);
        let pos = run(&mut world, id, |cx| default_pos(cx, &nav, 5, 0));
        let mut expected = JavaRandom::new(42);
        let first = (
            expected.next_int(11) - 5,
            expected.next_int(1),
            expected.next_int(11) - 5,
        );
        for _ in 1..10 {
            expected.next_int(11);
            expected.next_int(1);
            expected.next_int(11);
        }
        // Full light everywhere: every candidate is worth the same, the first wins.
        assert_eq!(
            pos,
            Some(Vec3::new(
                f64::from(first.0) + 0.5,
                f64::from(first.1) + 1.0,
                f64::from(first.2) + 0.5
            ))
        );
        assert_eq!(
            world.context().entity_random.next_int(1000),
            expected.next_int(1000)
        );
    }

    #[test]
    fn a_home_adds_two_doubles_per_attempt() {
        let mut world = floor_world();
        let (id, nav) = add(&mut world, "zombie");
        run(&mut world, id, |cx| {
            cx.mob_mut().mob.home = Some((BlockPos::new(0, 1, 0), 10));
        });
        world.seed_randoms(7, 0, 0);
        let pos = run(&mut world, id, |cx| default_pos(cx, &nav, 5, 0));
        assert!(pos.is_some());
        let mut expected = JavaRandom::new(7);
        for _ in 0..10 {
            expected.next_int(11);
            expected.next_int(1);
            expected.next_int(11);
            expected.next_double();
            expected.next_double();
        }
        assert_eq!(
            world.context().entity_random.next_int(1000),
            expected.next_int(1000)
        );
    }

    #[test]
    fn land_pos_lifts_candidates_out_of_solid_blocks() {
        let mut world = floor_world();
        for x in -8..8 {
            for z in -8..8 {
                world.put(BlockPos::new(x, 1, z), st("stone"));
            }
        }
        let (id, nav) = add(&mut world, "cow");
        world.seed_randoms(3, 0, 0);
        let pos = run(&mut world, id, |cx| land_pos(cx, &nav, 5, 0)).unwrap();
        assert_eq!(pos.y, 2.0);
        assert_eq!(pos.x.fract().abs(), 0.5);
    }

    #[test]
    fn default_pos_away_heads_away() {
        let mut world = floor_world();
        let (id, nav) = add(&mut world, "zombie");
        for seed in 0..8 {
            world.seed_randoms(seed, 0, 0);
            let away = Vec3::new(-10.0, 1.0, 0.5);
            if let Some(pos) = run(&mut world, id, |cx| default_pos_away(cx, &nav, 5, 0, away)) {
                assert!(pos.x >= 0.5, "{pos:?}");
            }
        }
    }

    #[test]
    fn structure_ai14_land_away_on_the_spot_draws_east_then_north() {
        // Standing exactly on the avoided point: the search direction comes from
        // two next_double draws, eastward first. A second world seeded the same
        // whose avoided point sits opposite those two draws must search the same.
        let mut world = floor_world();
        let (id, nav) = add(&mut world, "zombie");
        world.seed_randoms(42, 0, 0);
        let on_the_spot = run(&mut world, id, |cx| {
            land_pos_away(cx, &nav, (0.0, 5.0), 0, Vec3::new(0.5, 1.0, 0.5))
        });
        let mut drawn = JavaRandom::new(42);
        let east = drawn.next_double() - 0.5;
        let north = drawn.next_double() - 0.5;
        let mut world = floor_world();
        let (id, nav) = add(&mut world, "zombie");
        world.seed_randoms(42, 0, 0);
        // Burn the same two draws so the search draws line up.
        world.context().entity_random.next_double();
        world.context().entity_random.next_double();
        let opposite = run(&mut world, id, |cx| {
            land_pos_away(
                cx,
                &nav,
                (0.0, 5.0),
                0,
                Vec3::new(0.5 - east, 1.0, 0.5 - north),
            )
        });
        assert!(on_the_spot.is_some());
        assert_eq!(on_the_spot, opposite);
    }

    #[test]
    fn walk_target_values_follow_light_and_grass() {
        let mut world = floor_world();
        world.put(BlockPos::new(3, 0, 3), st("grass_block"));
        let (zombie, _) = add(&mut world, "zombie");
        let (cow, _) = add(&mut world, "cow");
        world.fill_sky_light(0);
        let p = BlockPos::new(1, 1, 1);
        assert_eq!(run(&mut world, zombie, |cx| walk_target_value(cx, p)), 0.5);
        assert_eq!(run(&mut world, cow, |cx| walk_target_value(cx, p)), -0.5);
        let grass = BlockPos::new(3, 1, 3);
        assert_eq!(
            run(&mut world, cow, |cx| walk_target_value(cx, grass)),
            10.0
        );
        // The bee overrides the animal value: air 10 whatever the light, any block 0.
        let (bee, _) = add(&mut world, "bee");
        assert_eq!(run(&mut world, bee, |cx| walk_target_value(cx, p)), 10.0);
        let solid = BlockPos::new(7, 1, 7);
        world.put(solid, st("stone"));
        assert_eq!(run(&mut world, bee, |cx| walk_target_value(cx, solid)), 0.0);
        world.set_sky_light(p, 15);
        assert_eq!(light_magic_value(&world, p), 1.0);
        world.context().environment.dimension = "minecraft:the_nether";
        let dark = BlockPos::new(2, 1, 2);
        assert!((light_magic_value(&world, dark) - 0.1).abs() < 1e-7);
    }

    #[test]
    fn direction_within_radians_pins_draw_order_and_the_height_gate() {
        // Draw order matters: the float turn draw comes before the rooted
        // double reach draw, and the integer height draw happens only when
        // both projections stay inside the farthest square.
        let mut saw_some = false;
        let mut saw_none = false;
        for seed in 0..50_i64 {
            let mut world = floor_world();
            let (id, _) = add(&mut world, "zombie");
            world.seed_randoms(seed, 0, 0);
            let got = run(&mut world, id, |cx| {
                random_direction_within_radians(cx, 1.0, 5.0, 2, 3, 0.8, -0.6, 1.2)
            });
            let mut expected_rng = JavaRandom::new(seed);
            let centre = crate::util::mth::atan2(-0.6, 0.8) - f64::from(HALF_PI_F);
            let angle = centre + f64::from(2.0 * expected_rng.next_float() - 1.0) * 1.2;
            let rooted = expected_rng.next_double().sqrt();
            let reach = (1.0 + rooted * (5.0 - 1.0)) * f64::from(SQRT_OF_TWO);
            let east = -reach * angle.sin();
            let north = reach * angle.cos();
            let expected = if east.abs() > 5.0 || north.abs() > 5.0 {
                saw_none = true;
                None
            } else {
                saw_some = true;
                let height = expected_rng.next_int(5) - 2 + 3;
                Some(containing(Vec3::new(east, f64::from(height), north)))
            };
            assert_eq!(got, expected, "seed {seed}");
            assert_eq!(
                world.context().entity_random.next_int(1000),
                expected_rng.next_int(1000),
                "seed {seed} left the draws at a different point"
            );
        }
        assert!(saw_some && saw_none);
    }

    #[test]
    fn toward_direction_pins_the_home_pull_draws() {
        // With no home, or a reach that is not over one, nothing is drawn.
        for (home, reach) in [(None, 10.0), (Some((BlockPos::new(0, 1, 0), 10)), 1.0)] {
            let mut world = floor_world();
            let (id, _) = add(&mut world, "zombie");
            if let Some(h) = home {
                run(&mut world, id, |cx| {
                    cx.mob_mut().mob.home = Some(h);
                });
            }
            world.seed_randoms(42, 0, 0);
            let got = run(&mut world, id, |cx| {
                pos_toward_direction(cx, reach, BlockPos::new(3, 2, -4))
            });
            assert_eq!(got, BlockPos::new(3, 3, -4));
            assert_eq!(
                world.context().entity_random.next_int(1000),
                JavaRandom::new(42).next_int(1000)
            );
        }
        // Inside the gate the east pull draws before the south pull; a mob
        // past the home coordinate on an axis is pulled back on that axis,
        // and a mob before it is pulled forward.
        let mut world = floor_world();
        let (id, _) = add(&mut world, "zombie");
        run(&mut world, id, |cx| {
            cx.mob_mut().mob.home = Some((BlockPos::new(0, 1, 0), 10));
        });
        world.seed_randoms(11, 0, 0);
        let got = run(&mut world, id, |cx| {
            pos_toward_direction(cx, 4.0, BlockPos::new(2, 0, 2))
        });
        let mut rng = JavaRandom::new(11);
        let east_pull = rng.next_double() * 4.0 / 2.0;
        let south_pull = rng.next_double() * 4.0 / 2.0;
        let expected = containing(Vec3::new(
            2.0 - east_pull + 0.5,
            1.0,
            2.0 - south_pull + 0.5,
        ));
        assert_eq!(got, expected);
        assert_eq!(
            world.context().entity_random.next_int(1000),
            rng.next_int(1000)
        );

        let mut world = floor_world();
        let (id, _) = add(&mut world, "zombie");
        run(&mut world, id, |cx| {
            cx.mob_mut().mob.home = Some((BlockPos::new(5, 1, 5), 10));
        });
        world.seed_randoms(11, 0, 0);
        let got = run(&mut world, id, |cx| {
            pos_toward_direction(cx, 6.0, BlockPos::new(0, 0, 0))
        });
        let mut rng = JavaRandom::new(11);
        let east_pull = rng.next_double() * 6.0 / 2.0;
        let south_pull = rng.next_double() * 6.0 / 2.0;
        let expected = containing(Vec3::new(east_pull + 0.5, 1.0, south_pull + 0.5));
        assert_eq!(got, expected);
        assert_eq!(
            world.context().entity_random.next_int(1000),
            rng.next_int(1000)
        );
    }

    #[test]
    fn move_up_out_of_solid_stops_at_the_top() {
        let solid = |p: BlockPos| p.y < 5;
        assert_eq!(
            move_up_out_of_solid(BlockPos::new(0, 2, 0), 10, solid),
            BlockPos::new(0, 5, 0)
        );
        assert_eq!(
            move_up_out_of_solid(BlockPos::new(0, 7, 0), 10, solid),
            BlockPos::new(0, 7, 0)
        );
        assert_eq!(
            move_up_out_of_solid(BlockPos::new(0, 2, 0), 3, solid),
            BlockPos::new(0, 4, 0)
        );
    }
}
