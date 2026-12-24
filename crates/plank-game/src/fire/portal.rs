//! Nether portals (design D22; package FI): `PortalShape` (finding an obsidian frame around a
//! position and filling it) and the nether portal block, which only a lit frame places.
//!
//! **Finding a shape** along an axis ([`find_any_shape`]; the frame's right is west for the X
//! axis, south for Z): from the position, go down through empty blocks (air, `#fire`, portal
//! blocks) at most 21; walk left over empty blocks standing on frame blocks until a frame
//! block: the bottom-left corner is the last empty one (none without a frame within 21). The
//! width is the same walk to the right from the corner (2..21, else 0). The height counts the
//! rows, bottom up and at most 21, whose two side blocks are frame blocks and whose inner
//! blocks are all empty (portal blocks among them are counted); it is kept when it is 3..21
//! and the row above is all frame blocks, else 0. A shape is valid when both sizes are in
//! range; an empty shape ([`find_empty_portal_shape`]) is a valid one holding no portal
//! block, tried on the preferred axis first, then on the other.
//!
//! **Lighting** ([`create_portal_blocks`]): every block of the shape becomes `nether_portal`
//! with the shape's axis (flags 18: clients and known shape; no neighbour or shape updates),
//! in `BlockPos.betweenClosed` order (x, then y, then z, ascending).
//!
//! **The portal block** ([`update_shape`]): an update from its own axis or from above or
//! below, by a block that is not a portal block, removes it unless the shape along its axis is
//! still complete (valid and full of portal blocks). Removing one frame block therefore
//! removes the whole portal in the same action, block by block through the shape updates. Its
//! random tick spawns zombified piglins when monsters may spawn, the difficulty is not
//! peaceful, `gameplay/nether_portal_spawns_piglin` holds, `nextInt(2000)` is under the
//! difficulty id and a non-spectator player is within 128 blocks of the chunk ([`random_tick`]);
//! Paper's portal piglin switches can turn the spawns off or leave them unaware.
//!
//! **Travel** (M12, package Q2): [`process`] times an entity's stay in a portal, [`forcer`]
//! finds or builds the nether portal at the other end, [`end`] builds the end's arrival
//! platform and finds end gateway exits. The application moves the entities.

pub mod end;
pub mod forcer;
pub mod process;

use plank_types::{BlockPos, Vec3};

use super::{in_fire_tag, is_portal, is_portal_frame, portal_default};
use crate::blocks::ShapeUpdate;
use crate::blocks::families::state::{self, Axis, axis, get, is_horizontal, with};
use crate::interaction::place_context::PlaceContext;
use crate::loot::random::RandomSource;
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, relative};

/// `PortalShape.MIN_WIDTH`.
pub const MIN_WIDTH: i32 = 2;
/// `PortalShape.MAX_WIDTH`.
pub const MAX_WIDTH: i32 = 21;
/// `PortalShape.MIN_HEIGHT`.
pub const MIN_HEIGHT: i32 = 3;
/// `PortalShape.MAX_HEIGHT`.
pub const MAX_HEIGHT: i32 = 21;
/// The flags of the portal blocks a lit frame writes (clients, known shape).
pub const PORTAL_FLAGS: UpdateFlags = UpdateFlags(18);

/// A portal frame along one axis (`PortalShape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortalShape {
    /// The portal's axis (X or Z).
    pub axis: Axis,
    /// The portal blocks already inside the frame.
    pub portal_blocks: i32,
    /// The frame's right (west for X, south for Z).
    pub right: Direction,
    /// The bottom-left inner block.
    pub bottom_left: BlockPos,
    /// The inner width (0 when there is none).
    pub width: i32,
    /// The inner height (0 when there is none).
    pub height: i32,
}

impl PortalShape {
    /// `isValid`: width 2..21 and height 3..21.
    pub const fn is_valid(&self) -> bool {
        self.width >= MIN_WIDTH
            && self.width <= MAX_WIDTH
            && self.height >= MIN_HEIGHT
            && self.height <= MAX_HEIGHT
    }

    /// `isComplete`: valid and full of portal blocks.
    pub const fn is_complete(&self) -> bool {
        self.is_valid() && self.portal_blocks == self.width * self.height
    }
}

/// `pos` moved `distance` blocks towards `direction`.
fn offset(pos: BlockPos, direction: Direction, distance: i32) -> BlockPos {
    let [dx, dy, dz] = state::step(direction);
    BlockPos::new(
        pos.x + dx * distance,
        pos.y + dy * distance,
        pos.z + dz * distance,
    )
}

/// `PortalShape.isEmpty`: air, `#fire` or a portal block.
fn is_empty(state: u16) -> bool {
    state::is_air(state) || in_fire_tag(state) || is_portal(state)
}

/// `PortalShape.findEmptyPortalShape`: a valid shape without portal blocks around `pos`, on
/// `preferred` first, then on the other horizontal axis.
pub fn find_empty_portal_shape(
    world: &dyn BlockWorld,
    pos: BlockPos,
    preferred: Axis,
) -> Option<PortalShape> {
    let empty = |shape: &PortalShape| shape.is_valid() && shape.portal_blocks == 0;
    let first = find_any_shape(world, pos, preferred);
    if empty(&first) {
        return Some(first);
    }
    let other = if preferred == Axis::X {
        Axis::Z
    } else {
        Axis::X
    };
    Some(find_any_shape(world, pos, other)).filter(empty)
}

/// `PortalShape.findAnyShape`; see the module documentation.
pub fn find_any_shape(world: &dyn BlockWorld, pos: BlockPos, axis: Axis) -> PortalShape {
    let right = if axis == Axis::X {
        Direction::West
    } else {
        Direction::South
    };
    let mut shape = PortalShape {
        axis,
        portal_blocks: 0,
        right,
        bottom_left: pos,
        width: 0,
        height: 0,
    };
    let Some(bottom_left) = bottom_left(world, right, pos) else {
        return shape;
    };
    shape.bottom_left = bottom_left;
    let width = distance_until_edge_above_frame(world, bottom_left, right);
    if !(MIN_WIDTH..=MAX_WIDTH).contains(&width) {
        return shape;
    }
    shape.width = width;
    let height = distance_until_top(world, bottom_left, right, width, &mut shape.portal_blocks);
    if (MIN_HEIGHT..=MAX_HEIGHT).contains(&height)
        && has_top_frame(world, bottom_left, right, width, height)
    {
        shape.height = height;
    }
    shape
}

/// `PortalShape.calculateBottomLeft`.
fn bottom_left(world: &dyn BlockWorld, right: Direction, mut pos: BlockPos) -> Option<BlockPos> {
    let min_y = world.min_y().max(pos.y - MAX_HEIGHT);
    while pos.y > min_y && is_empty(world.state(relative(pos, Direction::Down))) {
        pos = relative(pos, Direction::Down);
    }
    let left = right.opposite();
    let edge = distance_until_edge_above_frame(world, pos, left) - 1;
    (edge >= 0).then(|| offset(pos, left, edge))
}

/// `PortalShape.getDistanceUntilEdgeAboveFrame`: how many empty blocks standing on frame
/// blocks lie between `pos` and a frame block towards `direction` (0 when the walk meets
/// anything else first, or goes past 21).
fn distance_until_edge_above_frame(
    world: &dyn BlockWorld,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    for width in 0..=MAX_WIDTH {
        let at = offset(pos, direction, width);
        let state = world.state(at);
        if !is_empty(state) {
            return if is_portal_frame(state) { width } else { 0 };
        }
        if !is_portal_frame(world.state(relative(at, Direction::Down))) {
            return 0;
        }
    }
    0
}

/// `PortalShape.getDistanceUntilTop`: the rows from the bottom whose sides are frame blocks
/// and whose inside is empty, counting the portal blocks inside into `portal_blocks`.
fn distance_until_top(
    world: &dyn BlockWorld,
    bottom_left: BlockPos,
    right: Direction,
    width: i32,
    portal_blocks: &mut i32,
) -> i32 {
    for height in 0..MAX_HEIGHT {
        let row = offset(bottom_left, Direction::Up, height);
        // The post behind the first cell is read before the one past the last.
        let framed = [-1, width]
            .into_iter()
            .all(|side| is_portal_frame(world.state(offset(row, right, side))));
        // Portal blocks count as they are met, even in a row that turns out to be blocked.
        let open = framed
            && (0..width).all(|across| {
                let inside = world.state(offset(row, right, across));
                if !is_empty(inside) {
                    return false;
                }
                if is_portal(inside) {
                    *portal_blocks += 1;
                }
                true
            });
        if !open {
            return height;
        }
    }
    MAX_HEIGHT
}

/// `PortalShape.hasTopFrame`: the row above the shape is all frame blocks.
fn has_top_frame(
    world: &dyn BlockWorld,
    bottom_left: BlockPos,
    right: Direction,
    width: i32,
    height: i32,
) -> bool {
    let top = offset(bottom_left, Direction::Up, height);
    (0..width).all(|i| is_portal_frame(world.state(offset(top, right, i))))
}

/// The portal block of `axis`.
fn portal_state(axis: Axis) -> u16 {
    with(portal_default(), "axis", axis.name())
}

/// `PortalShape.createPortalBlocks`; see the module documentation.
pub fn create_portal_blocks(world: &mut dyn BlockWorld, shape: &PortalShape) {
    let portal = portal_state(shape.axis);
    let far = offset(
        offset(shape.bottom_left, Direction::Up, shape.height - 1),
        shape.right,
        shape.width - 1,
    );
    let near = shape.bottom_left;
    let (min, max) = (
        BlockPos::new(near.x.min(far.x), near.y.min(far.y), near.z.min(far.z)),
        BlockPos::new(near.x.max(far.x), near.y.max(far.y), near.z.max(far.z)),
    );
    for z in min.z..=max.z {
        for y in min.y..=max.y {
            for x in min.x..=max.x {
                world.set_block_default(BlockPos::new(x, y, z), portal, PORTAL_FLAGS);
            }
        }
    }
}

/// The axis of a portal state.
fn portal_axis(state: u16) -> Axis {
    if get(state, "axis") == Some("z") {
        Axis::Z
    } else {
        Axis::X
    }
}

/// `getStateForPlacement` (the block's default state; only a lit frame places portals).
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state::default_state(state))
}

/// `NetherPortalBlock.updateShape`; see the module documentation.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let update_axis = axis(update.direction);
    let own = portal_axis(state);
    let wrong_axis = own != update_axis && is_horizontal(update.direction);
    if !wrong_axis
        && !is_portal(update.neighbor_state)
        && !find_any_shape(world.as_dyn(), update.pos, own).is_complete()
    {
        0
    } else {
        state
    }
}

/// The random tick of the portal block: vanilla's zombified piglin spawn.
///
/// `level.isSpawningMonsters() && difficulty != PEACEFUL &&
/// gameplay/nether_portal_spawns_piglin && random.nextInt(2000) < difficulty id &&
/// anyPlayerCloseEnoughForSpawning(pos)`: walk down through the portal, and when the block it
/// stands on is a valid spawn floor, spawn a zombified piglin above it (finalized for
/// `STRUCTURE`, added with Paper's `NETHER_PORTAL` spawn reason) and set
/// its portal cooldown. The player check is a non-spectator player within 128 blocks of the
/// chunk's centre (horizontal only).
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = state;
    let difficulty = world.context_ref().environment.difficulty;
    let rules = world.context_ref().rules;
    let environment = world.context_ref().environment;
    if !environment.enable_zombie_pigmen_portal_spawns {
        return;
    }
    if !(rules.spawn_mobs && rules.spawn_monsters) {
        return;
    }
    if difficulty <= 0 {
        return;
    }
    if !environment.nether_portal_spawns_piglin {
        return;
    }
    if random.next_int_bounded(2000) >= difficulty {
        return;
    }
    if !any_player_close_enough_for_spawning(world, pos) {
        return;
    }
    let mut floor = pos;
    while is_portal(world.state(floor)) {
        floor = relative(floor, Direction::Down);
    }
    let Some(type_id) = crate::entity::types::type_id("minecraft:zombified_piglin") else {
        return;
    };
    // `BlockState.isValidSpawn(level, pos, ZOMBIFIED_PIGLIN)`: the test uses the entity
    // type, so magma accepts this fire-immune type (official 26.3 and 26.4).
    let fire_immune = crate::entity::types::info(type_id).is_some_and(|info| info.fire_immune);
    if !crate::entity::mob::kinds::zombie::valid_spawn_floor_for(world.state(floor), fire_immune) {
        return;
    }
    let at = relative(floor, Direction::Up);
    let spawn_pos = Vec3::new(
        f64::from(at.x) + 0.5,
        f64::from(at.y),
        f64::from(at.z) + 0.5,
    );
    let mut entity = crate::entity::mob::spawn::create(world, type_id, spawn_pos);
    // `snapTo`: the level random's yaw, already wrapped, for the entity and its body.
    let yaw = crate::entity::ai::control::wrap_degrees(world.context().random.next_float() * 360.0);
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = 0.0;
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
    }
    let mut group = crate::entity::mob::spawn::SpawnGroupData::default();
    crate::entity::mob::spawn::finalize_spawn(
        world,
        &mut entity,
        crate::hooks::SpawnReason::NetherPortal,
        &mut group,
    );
    // Paper's nerf switch: the portal piglin is spawned, but unaware (`Mob.aware`).
    if world
        .context_ref()
        .environment
        .nerf_pigmen_from_nether_portals
        && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
    {
        mob.mob.aware = false;
    }
    restart_spawn_cooldown(world, &mut entity);
    crate::entity::mob::spawn::add_mob(world, entity, crate::hooks::SpawnReason::NetherPortal);
}

/// `NetherPortalBlock.randomTick`: `setPortalCooldown()` of the spawned piglin and of the
/// vehicle it came with (a jockey's chicken).
fn restart_spawn_cooldown(world: &mut dyn BlockWorld, piglin: &mut crate::entity::Entity) {
    piglin.base.portal_cooldown = process::dimension_changing_delay(world.as_dyn(), piglin);
    let Some(vehicle) = piglin.base.vehicle else {
        return;
    };
    let Some(delay) = world
        .context_ref()
        .entities
        .get(vehicle)
        .map(|entity| process::dimension_changing_delay(world.as_dyn(), entity))
    else {
        return;
    };
    if let Some(entity) = world.context().entities.get_mut(vehicle) {
        entity.base.portal_cooldown = delay;
    }
}

/// `ServerLevel.anyPlayerCloseEnoughForSpawning(pos)`: a non-spectator player whose horizontal
/// distance to the chunk centre (block `x * 16 + 8`) is under 128 blocks.
fn any_player_close_enough_for_spawning(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let centre_x = f64::from(pos.x.div_euclid(16) * 16 + 8);
    let centre_z = f64::from(pos.z.div_euclid(16) * 16 + 8);
    world.players().iter().any(|player| {
        if player.spectator {
            return false;
        }
        let dx = centre_x - player.feet.x;
        let dz = centre_z - player.feet.z;
        dx * dx + dz * dz < 16384.0
    })
}

#[cfg(test)]
mod spawn_cooldown_tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    #[test]
    fn a_portal_spawned_jockey_cools_down_with_its_chicken() {
        let mut world = MemoryWorld::new();
        let at = Vec3::new(0.5, 64.0, 0.5);
        let chicken = world.add_mob("minecraft:chicken", at);
        let ty = crate::entity::types::type_id("minecraft:zombified_piglin").unwrap();
        let mut piglin = crate::entity::mob::spawn::create(&mut world, ty, at);
        piglin.base.vehicle = Some(chicken);
        restart_spawn_cooldown(&mut world, &mut piglin);
        assert_eq!(piglin.base.portal_cooldown, 300);
        let chicken = world.context_ref().entities.get(chicken).unwrap();
        assert_eq!(chicken.base.portal_cooldown, 300);
    }
}
