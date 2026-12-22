//! `GroundPathNavigation` (M11a design §5 NV, P7): the surface search of a target, the
//! surface height the mob is measured at, and the sun avoidance of `trimPath`. Door flags only
//! reach the evaluator (`setCanOpenDoors`, `setCanPassDoors`); the navigation never opens a
//! door.

use plank_types::{BlockPos, Vec3};

use super::{containing, water_at};
use crate::entity::ai::path::path::Path;
use crate::entity::mob::MobCtx;
use crate::world::BlockWorld;

/// How many blocks of floatable fluid `getSurfaceY` climbs before it gives up.
const MAX_SURFACE_STEPS: i32 = 16;

fn is_air(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    plank_data::blocks::is_air(world.state(pos))
}

/// `BlockState.isSolid` (the legacy solid flag).
fn is_solid(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    plank_data::physics::state(world.state(pos)).is_some_and(|p| p.solid)
}

/// `findSurfacePosition(pos)`: an air target drops to the block above the first non-air
/// block below it (or, with nothing below, rises to the first non-air block above it and goes
/// on from there); a solid target rises to the first non-solid block above it.
pub fn find_surface_position(world: &dyn BlockWorld, target: BlockPos) -> BlockPos {
    // World reads stay in scan order: the target itself, then downwards,
    // then (only when nothing was found below) upwards, and finally the
    // solidity of the resting cell and the cells above it.
    let lowest_y = world.min_y();
    let highest_y = lowest_y + world.height() - 1;
    let column_cell = |height: i32| BlockPos::new(target.x, height, target.z);
    let mut resting = target;
    if is_air(world, target) {
        let mut scan_height = target.y - 1;
        while scan_height >= lowest_y && is_air(world, column_cell(scan_height)) {
            scan_height -= 1;
        }
        if scan_height >= lowest_y {
            return column_cell(scan_height + 1);
        }
        scan_height = target.y + 1;
        while scan_height <= highest_y && is_air(world, column_cell(scan_height)) {
            scan_height += 1;
        }
        resting = column_cell(scan_height);
    }
    if !is_solid(world, resting) {
        return resting;
    }
    let mut scan_height = resting.y + 1;
    while scan_height <= highest_y && is_solid(world, column_cell(scan_height)) {
        scan_height += 1;
    }
    column_cell(scan_height)
}

/// `getSurfaceY`: in floatable fluid with `can_float`, the first block above the mob's block
/// without floatable fluid (the mob's block y after more than 16 steps); otherwise
/// `floor(y + 0.5)`.
pub fn surface_y(mob: &MobCtx<'_>, may_float: bool) -> i32 {
    let standing = mob.base();
    if !standing.physics.in_water || !may_float {
        return super::floor(standing.pos.y + 0.5);
    }
    // The fluid is re-read at every height on the way up, including the
    // height just climbed to; running past the step limit reports the
    // mob's own block height rather than the height climbed to.
    let mob_block_height = standing.block_pos().y;
    let mut fluid_top = mob_block_height;
    let cell_at_height =
        |height: i32| containing(Vec3::new(standing.pos.x, f64::from(height), standing.pos.z));
    let mut climbed_steps = 0;
    while water_at(mob.world.as_dyn(), cell_at_height(fluid_top)) {
        fluid_top += 1;
        climbed_steps += 1;
        if climbed_steps > MAX_SURFACE_STEPS {
            return mob_block_height;
        }
    }
    fluid_top
}

/// `canSeeSky(pos)`: full sky light there.
pub fn can_see_sky(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::world::light::sky_light(world, pos) >= crate::world::light::MAX_LIGHT
}

/// The sun avoidance of `trimPath`: nothing when the mob (at half a block above its feet)
/// sees the sky; otherwise the path ends before its first node that sees the sky.
pub fn trim_sun(mob: &MobCtx<'_>, path: &mut Path) {
    let world = mob.world.as_dyn();
    let pos = mob.base().pos;
    if can_see_sky(world, containing(Vec3::new(pos.x, pos.y + 0.5, pos.z))) {
        return;
    }
    if let Some(i) = path
        .nodes
        .iter()
        .position(|node| can_see_sky(world, node.pos()))
    {
        path.truncate(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::players::NoPlayers;
    use crate::world::memory::MemoryWorld;

    fn st(name: &str) -> u16 {
        plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn surface_with(world: &mut MemoryWorld, id: i32, can_float: bool) -> i32 {
        let mut players = NoPlayers;
        let mob = MobCtx {
            world,
            players: &mut players,
            id,
        };
        surface_y(&mob, can_float)
    }

    #[test]
    fn surface_height_climbs_fluid_and_falls_back_to_the_rounded_height() {
        let mut world = MemoryWorld::new();
        for y in 61..=63 {
            world.put(BlockPos::new(0, y, 0), st("water"));
        }
        let id = world.add_mob("minecraft:zombie", Vec3::new(0.5, 61.4, 0.5));
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .physics
            .in_water = true;
        // Floating: the climb stops at the first block without floatable fluid.
        assert_eq!(surface_with(&mut world, id, true), 64);
        // Not allowed to float: the rounded position height instead.
        assert_eq!(surface_with(&mut world, id, false), 61);
        // Out of the water: also the rounded height.
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .physics
            .in_water = false;
        assert_eq!(surface_with(&mut world, id, true), 61);
    }

    #[test]
    fn surface_height_gives_up_after_the_step_limit() {
        let mut world = MemoryWorld::new();
        for y in 61..=95 {
            world.put(BlockPos::new(0, y, 0), st("water"));
        }
        let id = world.add_mob("minecraft:zombie", Vec3::new(0.5, 61.6, 0.5));
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .physics
            .in_water = true;
        // More than sixteen fluid blocks above the mob's block: the mob's
        // own block height comes back, not the climbed height.
        assert_eq!(surface_with(&mut world, id, true), 61);
        assert_eq!(surface_with(&mut world, id, false), 62);
    }
}
