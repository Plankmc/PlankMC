//! `SpawnUtil.trySpawnMob` (vanilla): the shared search-and-spawn path behind the
//! iron golem's summon and the sculk shrieker's warden. Each attempt draws a column
//! offset from the level random, scans it for a standing spot under the strategy,
//! creates the mob there (with its spawn finalization) and keeps the first that
//! passes the obstruction checks; a kept mob plays its ambient sound.

use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state;
use crate::entity::mob::{placement, spawn};
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `SpawnUtil.Strategy`: how a column's standing spot is recognized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Strategy {
    /// `LEGACY_IRON_GOLEM`: a solid, non-forbidden floor with air or liquid above.
    LegacyIronGolem,
    /// `ON_TOP_OF_COLLIDER`: an empty collision shape above a full top face.
    OnTopOfCollider,
}

/// `SpawnUtil.trySpawnMob(type, reason, level, start, attempts, rangeXZ, rangeY,
/// strategy, false)`: up to `attempts` columns around `start` (the level random draws
/// two ints per attempt, x then z, then `searchPos` sits `range_y` above `start` and
/// outside the world border is skipped), the first whose spot's mob passes
/// `checkSpawnObstruction` (plus, when `extra_no_collision`, the warden's own
/// no-collision test). A kept mob is added and plays its ambient sound; `draw_yaw`
/// keeps the golem path's level-random yaw draw between create and finalize.
#[allow(clippy::too_many_arguments, reason = "vanilla's trySpawnMob arguments")]
pub fn try_spawn_mob(
    world: &mut dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    start: BlockPos,
    attempts: i32,
    range_xz: i32,
    range_y: i32,
    strategy: Strategy,
    draw_yaw: bool,
    extra_no_collision: bool,
) -> Option<i32> {
    for _ in 0..attempts {
        let (dx, dz) = {
            let random = &mut world.context().random;
            (
                random.next_int_bounded(range_xz * 2 + 1) - range_xz,
                random.next_int_bounded(range_xz * 2 + 1) - range_xz,
            )
        };
        let search = BlockPos::new(
            start.x.wrapping_add(dx),
            start.y + range_y,
            start.z.wrapping_add(dz),
        );
        // `getWorldBorder().isWithinBounds(searchPos)` (the build height is checked too).
        if !world.in_bounds(search) {
            continue;
        }
        let Some(pos) = move_to_possible_spawn_position(world.as_dyn(), search, range_y, strategy)
        else {
            continue;
        };
        let center = Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        );
        // `entityType.create(...)`: the constructor, then (on the golem path) a yaw
        // from the level random and `finalizeSpawn`. Their draws stay made even when
        // the checks below refuse the mob.
        let mut entity = spawn::create(world, type_id, center);
        if draw_yaw {
            let yaw = world.context().random.next_float() * 360.0;
            crate::block_entity::spawner::set_spawn_yaw(&mut entity, yaw);
        }
        spawn::finalize_spawn(
            world,
            &mut entity,
            reason,
            &mut spawn::SpawnGroupData::default(),
        );
        if !placement::check_obstruction(world.as_dyn(), &entity) {
            continue;
        }
        if extra_no_collision
            && !crate::entity::physics::collide::no_collision(
                world.as_dyn(),
                &entity.base.bounding_box(),
                &crate::entity::physics::shapes::CollisionContext::empty(),
            )
        {
            continue;
        }
        let id = spawn::add_mob(world, entity, reason)?;
        spawn::play_ambient_sound(world, id);
        return Some(id);
    }
    None
}

/// `SpawnUtil.moveToPossibleSpawnPosition`: from `search` (already `range_y` above the
/// start), tests the column downwards for a block the strategy accepts and answers
/// the block above it.
pub fn move_to_possible_spawn_position(
    world: &dyn BlockWorld,
    search: BlockPos,
    spawn_range_y: i32,
    strategy: Strategy,
) -> Option<BlockPos> {
    let mut pos = search;
    let mut above_state = world.state(search);
    for _ in -spawn_range_y..=spawn_range_y {
        pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
        let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
        let current = world.state(pos);
        let accepted = match strategy {
            Strategy::LegacyIronGolem => legacy_iron_golem_can_spawn_on(current, above_state),
            Strategy::OnTopOfCollider => {
                crate::blocks::support::collision_shape(above_state).is_empty()
                    && crate::blocks::support::is_face_full(
                        crate::blocks::support::collision_shape(current),
                        plank_data::shapes::Face::Up,
                    )
            }
        };
        if accepted {
            return Some(above);
        }
        above_state = current;
    }
    None
}

/// `SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn`: the block below is not one of the
/// forbidden ones (leaves, glass and its panes, and a list of odd blocks), the space above is
/// air or a liquid block, and the block below is solid (or powder snow).
fn legacy_iron_golem_can_spawn_on(below: u16, above: u16) -> bool {
    let name = state::name(below);
    let ice = plank_data::physics::block_of_state(below)
        .is_some_and(|b| crate::blocks::classes::is_ice_block(b.class));
    let forbidden =
        ice || matches!(
            name,
            "minecraft:cobweb"
                | "minecraft:cactus"
                | "minecraft:glass_pane"
                | "minecraft:conduit"
                | "minecraft:tnt"
                | "minecraft:glowstone"
                | "minecraft:beacon"
                | "minecraft:sea_lantern"
                | "minecraft:tinted_glass"
                | "minecraft:glass"
        ) || name.ends_with("_stained_glass")
            || name.ends_with("_stained_glass_pane")
            || name.ends_with("_leaves");
    if forbidden {
        return false;
    }
    let above_open = state::is_air(above) || liquid_block(above);
    let below_solid = state::is_solid(below) || name == "minecraft:powder_snow";
    above_open && below_solid
}

/// `BlockState.liquid()`: the block is a liquid block (the property is set for water and
/// lava, not for a waterlogged solid block).
fn liquid_block(block_state: u16) -> bool {
    matches!(
        state::name(block_state),
        "minecraft:water" | "minecraft:lava"
    )
}
