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
pub fn find_surface_position(world: &dyn BlockWorld, pos: BlockPos) -> BlockPos {
    let min_y = world.min_y();
    let max_y = min_y + world.height() - 1;
    let mut pos = pos;
    if is_air(world, pos) {
        let mut y = pos.y - 1;
        while y >= min_y && is_air(world, BlockPos::new(pos.x, y, pos.z)) {
            y -= 1;
        }
        if y >= min_y {
            return BlockPos::new(pos.x, y + 1, pos.z);
        }
        y = pos.y + 1;
        while y <= max_y && is_air(world, BlockPos::new(pos.x, y, pos.z)) {
            y += 1;
        }
        pos = BlockPos::new(pos.x, y, pos.z);
    }
    if !is_solid(world, pos) {
        return pos;
    }
    let mut y = pos.y + 1;
    while y <= max_y && is_solid(world, BlockPos::new(pos.x, y, pos.z)) {
        y += 1;
    }
    BlockPos::new(pos.x, y, pos.z)
}

/// `getSurfaceY`: in floatable fluid with `can_float`, the first block above the mob's block
/// without floatable fluid (the mob's block y after more than 16 steps); otherwise
/// `floor(y + 0.5)`.
pub fn surface_y(mob: &MobCtx<'_>, can_float: bool) -> i32 {
    let base = mob.base();
    if base.physics.in_water && can_float {
        let block_y = base.block_pos().y;
        let mut surface = block_y;
        let column = |y: i32| containing(Vec3::new(base.pos.x, f64::from(y), base.pos.z));
        let mut steps = 0;
        while water_at(mob.world.as_dyn(), column(surface)) {
            surface += 1;
            steps += 1;
            if steps > MAX_SURFACE_STEPS {
                return block_y;
            }
        }
        surface
    } else {
        super::floor(base.pos.y + 0.5)
    }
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
