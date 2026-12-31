//! Where a passenger goes as it leaves a vehicle: `getDismountLocationForPassenger`, one rule
//! per vehicle class, for players and mobs alike, and the two cases of
//! `LivingEntity.dismountVehicle` that ask no rule (the vehicle removed or in a portal).

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::block_of;
use crate::blocks::families::state::{in_static_tag, is_water};
use crate::entity::vehicle::VehicleData;
use crate::entity::{Entity, EntityKind};
use crate::util::mth;
use crate::world::BlockWorld;

/// The vehicle classes that say where their passengers go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// `Entity`: on top of the vehicle, at its position (the happy ghast too).
    Top,
    /// `Animal`: the first free block around it.
    Animal,
    /// `AbstractHorse` (camels and llamas too): to the side of the main arm, the other side,
    /// its own place.
    Horse,
    /// `Strider`: the first free block out of lava, ahead of the passenger.
    Strider,
    /// `AbstractBoat`: beside the boat.
    Boat,
    /// `AbstractMinecart`: beside the rails.
    Minecart,
}

/// The rule of the entity type `name`.
fn rule_for(name: &str) -> Rule {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    if name.ends_with("_boat") || name.ends_with("_raft") {
        return Rule::Boat;
    }
    if name == "minecart" || name.ends_with("_minecart") {
        return Rule::Minecart;
    }
    match name {
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" | "llama"
        | "trader_llama" | "camel" | "camel_husk" => Rule::Horse,
        "strider" => Rule::Strider,
        "armadillo" | "axolotl" | "bee" | "cat" | "chicken" | "cow" | "fox" | "frog" | "goat"
        | "hoglin" | "mooshroom" | "nautilus" | "ocelot" | "panda" | "parrot" | "pig"
        | "polar_bear" | "rabbit" | "sheep" | "sniffer" | "turtle" | "wolf" | "zombie_nautilus" => {
            Rule::Animal
        }
        _ => Rule::Top,
    }
}

/// A pose a passenger may leave in: its box (`getDimensions(pose)`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PoseBox {
    pub width: f32,
    pub height: f32,
}

/// The passenger as the rules ask it.
#[derive(Debug, Clone)]
pub(super) struct Rider {
    pub feet: Vec3,
    pub yaw: f32,
    /// `getBbWidth()` and `getBbHeight()` of the pose it rides in.
    pub width: f32,
    pub height: f32,
    /// The main arm is the left one.
    pub left_handed: bool,
    /// `getDismountPoses()` in order: standing alone for a mob; standing, crouching and
    /// swimming for a player.
    pub poses: Vec<PoseBox>,
}

/// Where the passenger goes, and the pose of [`Rider::poses`] it was found for
/// (`setPose`), when the rule sets one.
pub(super) struct Dismount {
    pub pos: Vec3,
    pub pose: Option<usize>,
}

impl Dismount {
    const fn at(pos: Vec3) -> Self {
        Self { pos, pose: None }
    }

    const fn posed(pos: Vec3, pose: usize) -> Self {
        Self {
            pos,
            pose: Some(pose),
        }
    }
}

/// `LivingEntity.dismountVehicle` of a vehicle that is in the level: its rule, unless the
/// block it is in is a portal.
pub(super) fn from_vehicle(world: &dyn BlockWorld, vehicle: &Entity, rider: &Rider) -> Dismount {
    let pos = vehicle.base.pos;
    if !vehicle.base.is_alive() || in_static_tag(world.state(block_of(pos)), "minecraft:portals") {
        return Dismount::at(from_removed(world, pos, rider));
    }
    let top = Vec3::new(pos.x, vehicle.base.bounding_box()[4], pos.z);
    let name = crate::entity::types::type_name(vehicle.base.type_id).unwrap_or("");
    let found = match rule_for(name) {
        Rule::Top => None,
        Rule::Animal => animal(world, vehicle, rider),
        Rule::Horse => {
            return horse(world, vehicle, rider).unwrap_or_else(|| Dismount::at(pos));
        }
        Rule::Strider => strider(world, vehicle, rider),
        Rule::Boat => boat(world, vehicle, rider),
        Rule::Minecart => return minecart(world, vehicle, rider),
    };
    found.unwrap_or_else(|| Dismount::at(top))
}

/// `dismountVehicle` of a removed vehicle (or one in a portal): the passenger's position at
/// the higher of the two heights, then for a small passenger a free place around it
/// (`CollisionGetter.findFreePosition`).
pub(super) fn from_removed(world: &dyn BlockWorld, vehicle: Vec3, rider: &Rider) -> Vec3 {
    let target = Vec3::new(rider.feet.x, rider.feet.y.max(vehicle.y), rider.feet.z);
    let (width, height) = (f64::from(rider.width), f64::from(rider.height));
    if width > 4.0 || height > 4.0 {
        return target;
    }
    let half = height / 2.0;
    let center = Vec3::new(target.x, target.y + half, target.z);
    let allowed = [
        center.x - width / 2.0,
        center.y - half,
        center.z - width / 2.0,
        center.x + width / 2.0,
        center.y + half,
        center.z + width / 2.0,
    ];
    crate::entity::physics::collide::find_free_position(
        world,
        &crate::entity::physics::shapes::CollisionContext::empty(),
        &allowed,
        center,
        [width, height, width],
    )
    .map_or(target, |found| Vec3::new(found.x, found.y - half, found.z))
}

/// `DismountHelper.canDismountTo` for the box of `width` and `height` standing at `feet`: no
/// block in it, and inside the world border.
fn fits(world: &dyn BlockWorld, feet: Vec3, width: f64, height: f64) -> bool {
    let half = width / 2.0;
    let area: Aabb = [
        feet.x - half,
        feet.y,
        feet.z - half,
        feet.x + half,
        feet.y + height,
        feet.z + half,
    ];
    crate::living::respawn::can_dismount_to(world, feet, width, height)
        && world.world_border().is_within_bounds_box(&area)
}

fn fits_pose(world: &dyn BlockWorld, feet: Vec3, pose: PoseBox) -> bool {
    fits(world, feet, f64::from(pose.width), f64::from(pose.height))
}

/// The highest point of the collision shape at `pos`, `None` for an empty one.
fn shape_top(world: &dyn BlockWorld, pos: BlockPos) -> Option<f64> {
    plank_data::physics::state(world.state(pos))?
        .collision_shape()
        .iter()
        .map(|b| b[4])
        .reduce(f64::max)
}

/// `getBlockFloorHeight(pos)` when it is a valid floor (`isBlockFloorValid`): the block's own
/// top, or for an empty block the top of a full block or higher one below it.
fn floor_at(world: &dyn BlockWorld, pos: BlockPos) -> Option<f64> {
    floor_of(shape_top(world, pos), || {
        shape_top(world, BlockPos::new(pos.x, pos.y - 1, pos.z))
    })
    .filter(|floor| *floor < 1.0)
}

fn floor_of(here: Option<f64>, below: impl FnOnce() -> Option<f64>) -> Option<f64> {
    here.or_else(|| below().filter(|top| *top >= 1.0).map(|top| top - 1.0))
}

/// `Direction.fromYRot`'s horizontal step: south at yaw 0, then west, north, east.
fn facing_step(yaw: f32) -> [i32; 2] {
    #[allow(clippy::cast_possible_truncation, reason = "a quarter turn index")]
    let quarter = (f64::from(yaw) / 90.0 + 0.5).floor() as i32 & 3;
    match quarter {
        0 => [0, 1],
        1 => [-1, 0],
        2 => [0, -1],
        _ => [1, 0],
    }
}

/// `Direction.getClockWise` of a horizontal step.
const fn clockwise([x, z]: [i32; 2]) -> [i32; 2] {
    [-z, x]
}

/// `DismountHelper.offsetsForDirection`: right, left, back-right, back-left, forward-right,
/// forward-left, back, forward.
fn offsets_for_direction([fx, fz]: [i32; 2]) -> [[i32; 2]; 8] {
    let right = clockwise([fx, fz]);
    let left = [-right[0], -right[1]];
    let back = [-fx, -fz];
    [
        right,
        left,
        [back[0] + right[0], back[1] + right[1]],
        [back[0] + left[0], back[1] + left[1]],
        [fx + right[0], fz + right[1]],
        [fx + left[0], fz + left[1]],
        back,
        [fx, fz],
    ]
}

/// `Entity.getCollisionHorizontalEscapeVector`: how far to the side, along `degrees`, two
/// boxes of these widths are clear of each other.
fn escape(collider: f64, colliding: f64, degrees: f32) -> (f64, f64) {
    let distance = (collider + colliding + f64::from(1.0e-5_f32)) / 2.0;
    let radians = degrees * (core::f32::consts::PI / 180.0);
    let x = -mth::sin(radians);
    let z = mth::cos(radians);
    let scale = f64::from(x.abs().max(z.abs()));
    (
        f64::from(x) * distance / scale,
        f64::from(z) * distance / scale,
    )
}

/// The bottom centre of the block column `(x, z)` at height `y`.
fn bottom_center(x: i32, z: i32, y: f64) -> Vec3 {
    Vec3::new(f64::from(x) + 0.5, y, f64::from(z) + 0.5)
}

/// `Animal.getDismountLocationForPassenger`.
fn animal(world: &dyn BlockWorld, vehicle: &Entity, rider: &Rider) -> Option<Dismount> {
    let base = block_of(vehicle.base.pos);
    let offsets = offsets_for_direction(facing_step(vehicle.base.yaw));
    for (index, &pose) in rider.poses.iter().enumerate() {
        for [dx, dz] in offsets {
            let target = BlockPos::new(base.x + dx, base.y, base.z + dz);
            let Some(floor) = floor_at(world, target) else {
                continue;
            };
            let location = bottom_center(target.x, target.z, f64::from(target.y) + floor);
            if fits_pose(world, location, pose) {
                return Some(Dismount::posed(location, index));
            }
        }
    }
    None
}

/// `AbstractHorse.getDismountLocationForPassenger`: `None` when neither side has room.
fn horse(world: &dyn BlockWorld, vehicle: &Entity, rider: &Rider) -> Option<Dismount> {
    let turn = if rider.left_handed { -90.0 } else { 90.0 };
    [turn, -turn].into_iter().find_map(|side| {
        let (dx, dz) = escape(
            f64::from(vehicle.base.width),
            f64::from(rider.width),
            vehicle.base.yaw + side,
        );
        horse_side(world, vehicle, rider, (dx, dz))
    })
}

/// `getDismountLocationInDirection`: up the column at the side, not above the jump limit.
fn horse_side(
    world: &dyn BlockWorld,
    vehicle: &Entity,
    rider: &Rider,
    (dx, dz): (f64, f64),
) -> Option<Dismount> {
    let x = vehicle.base.pos.x + dx;
    let z = vehicle.base.pos.z + dz;
    let bounds = vehicle.base.bounding_box();
    let limit = bounds[4] + 0.75;
    for (index, &pose) in rider.poses.iter().enumerate() {
        let mut block = block_of(Vec3::new(x, bounds[1], z));
        loop {
            let floor = floor_of(shape_top(world, block), || {
                shape_top(world, BlockPos::new(block.x, block.y - 1, block.z))
            });
            if let Some(floor) = floor {
                if f64::from(block.y) + floor > limit {
                    break;
                }
                let location = Vec3::new(x, f64::from(block.y) + floor, z);
                if floor < 1.0 && fits_pose(world, location, pose) {
                    return Some(Dismount::posed(location, index));
                }
            }
            block = BlockPos::new(block.x, block.y + 1, block.z);
            if f64::from(block.y) >= limit {
                break;
            }
        }
    }
    None
}

/// `Strider.getDismountLocationForPassenger`.
fn strider(world: &dyn BlockWorld, vehicle: &Entity, rider: &Rider) -> Option<Dismount> {
    let bounds = vehicle.base.bounding_box();
    let (top, bottom) = (bounds[4], bounds[1] - 0.5);
    let mut targets: Vec<BlockPos> = Vec::new();
    for turn in [0.0, -22.5, 22.5, -45.0, 45.0] {
        let (dx, dz) = escape(
            f64::from(vehicle.base.width),
            f64::from(rider.width),
            rider.yaw + turn,
        );
        let mut block = block_of(Vec3::new(
            vehicle.base.pos.x + dx,
            top,
            vehicle.base.pos.z + dz,
        ));
        let mut y = top;
        while y > bottom {
            if !targets.contains(&block) {
                targets.push(block);
            }
            block = BlockPos::new(block.x, block.y - 1, block.z);
            y -= 1.0;
        }
    }
    for target in targets {
        if is_lava(world.state(target)) {
            continue;
        }
        let Some(floor) = floor_at(world, target) else {
            continue;
        };
        let location = bottom_center(target.x, target.z, f64::from(target.y) + floor);
        for (index, &pose) in rider.poses.iter().enumerate() {
            if fits_pose(world, location, pose) {
                return Some(Dismount::posed(location, index));
            }
        }
    }
    None
}

/// Whether the fluid of `state` is lava.
fn is_lava(state: u16) -> bool {
    crate::fluids::state::is_lava_type(crate::fluids::state::fluid_type(state))
}

/// `AbstractBoat.getDismountLocationForPassenger`: beside the boat, along the passenger's
/// escape vector, on the floor of the target block or of the one below, in any pose; `None`
/// (on top of the boat) over water or when nothing fits.
fn boat(world: &dyn BlockWorld, vehicle: &Entity, rider: &Rider) -> Option<Dismount> {
    // `getBbWidth() * Mth.SQRT_OF_TWO` multiplies in float.
    let (dx, dz) = escape(
        f64::from(vehicle.base.width * core::f32::consts::SQRT_2),
        f64::from(rider.width),
        rider.yaw,
    );
    let x = vehicle.base.pos.x + dx;
    let z = vehicle.base.pos.z + dz;
    let target = block_of(Vec3::new(x, vehicle.base.bounding_box()[4], z));
    let below = BlockPos::new(target.x, target.y - 1, target.z);
    if is_water(world.state(below)) {
        return None;
    }
    let targets: Vec<Vec3> = [target, below]
        .into_iter()
        .filter_map(|block| {
            floor_at(world, block).map(|floor| Vec3::new(x, f64::from(block.y) + floor, z))
        })
        .collect();
    rider.poses.iter().enumerate().find_map(|(index, &pose)| {
        targets
            .iter()
            .find(|&&target| fits_pose(world, target, pose))
            .map(|&target| Dismount::posed(target, index))
    })
}

/// `AbstractMinecart.getDismountLocationForPassenger`.
fn minecart(world: &dyn BlockWorld, vehicle: &Entity, rider: &Rider) -> Dismount {
    let facing = facing_step(vehicle.base.yaw);
    let flipped = matches!(&vehicle.kind, EntityKind::Vehicle(cart)
        if matches!(&cart.data, VehicleData::Minecart(data) if data.flipped_rotation));
    // `OldMinecartBehavior.getMotionDirection`: a quarter turn from where the cart faces.
    let forward = if flipped {
        clockwise([-facing[0], -facing[1]])
    } else {
        clockwise(facing)
    };
    let offsets = offsets_for_direction(forward);
    let cart = block_of(vehicle.base.pos);
    for (index, &pose) in rider.poses.iter().enumerate() {
        // `POSE_DISMOUNT_HEIGHTS`: a swimmer does not look one block down.
        let heights: &[i32] = if index == SWIMMING {
            &[0, 1]
        } else {
            &[0, 1, -1]
        };
        let width = f64::from(pose.width.min(1.0));
        for &dy in heights {
            for [dx, dz] in offsets {
                let target = BlockPos::new(cart.x + dx, cart.y + dy, cart.z + dz);
                let Some(floor) = non_climbable_floor(world, target) else {
                    continue;
                };
                let location = bottom_center(target.x, target.z, f64::from(target.y) + floor);
                if fits(world, location, width, f64::from(pose.height)) {
                    return Dismount::posed(location, index);
                }
            }
        }
    }
    // On top of the cart, in the first pose that has room above it.
    let top = vehicle.base.bounding_box()[4];
    let above = block_of(Vec3::new(vehicle.base.pos.x, top, vehicle.base.pos.z));
    let pos = Vec3::new(vehicle.base.pos.x, top, vehicle.base.pos.z);
    let pose = rider
        .poses
        .iter()
        .position(|pose| top + f64::from(pose.height) <= ceiling(world, above, top, pose.height));
    Dismount { pos, pose }
}

/// The index of the swimming pose in a player's [`Rider::poses`].
const SWIMMING: usize = 2;

/// [`floor_at`] over the shapes a rider cannot climb (`nonClimbableShape`).
fn non_climbable_floor(world: &dyn BlockWorld, pos: BlockPos) -> Option<f64> {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::living::respawn::floor_height(world.state(pos), world.state(below))
}

/// `DismountHelper.findCeilingFrom`: the bottom of the first block shape upwards from `from`,
/// as far as a box of `height` standing at `top` reaches.
fn ceiling(world: &dyn BlockWorld, from: BlockPos, top: f64, height: f32) -> f64 {
    let mut y = 0;
    while f64::from(y) < (top - f64::from(from.y) + f64::from(height)).ceil() {
        let block = BlockPos::new(from.x, from.y + y, from.z);
        let bottom = plank_data::physics::state(world.state(block))
            .and_then(|p| p.collision_shape().iter().map(|b| b[1]).reduce(f64::min));
        if let Some(bottom) = bottom {
            return f64::from(from.y + y) + bottom;
        }
        y += 1;
    }
    f64::INFINITY
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every entity type of the game and the rule its passengers follow; a type that is not
    /// listed puts them on top of itself.
    #[test]
    fn every_entity_type_has_its_rule() {
        let listed = |rule: Rule| -> Vec<&'static str> {
            let registry = plank_data::registry::static_registry("minecraft:entity_type")
                .expect("the entity types");
            let mut names: Vec<&str> = (0..)
                .map_while(|id| registry.entry(id))
                .filter(|name| rule_for(name) == rule)
                .filter_map(|name| name.strip_prefix("minecraft:"))
                .collect();
            names.sort_unstable();
            names
        };
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                assert_eq!(
                    listed(Rule::Horse),
                    [
                        "camel",
                        "camel_husk",
                        "donkey",
                        "horse",
                        "llama",
                        "mule",
                        "skeleton_horse",
                        "trader_llama",
                        "zombie_horse",
                    ]
                );
                assert_eq!(listed(Rule::Strider), ["strider"]);
                assert_eq!(
                    listed(Rule::Animal),
                    [
                        "armadillo",
                        "axolotl",
                        "bee",
                        "cat",
                        "chicken",
                        "cow",
                        "fox",
                        "frog",
                        "goat",
                        "hoglin",
                        "mooshroom",
                        "nautilus",
                        "ocelot",
                        "panda",
                        "parrot",
                        "pig",
                        "polar_bear",
                        "rabbit",
                        "sheep",
                        "sniffer",
                        "turtle",
                        "wolf",
                        "zombie_nautilus",
                    ]
                );
                assert_eq!(
                    listed(Rule::Minecart),
                    [
                        "chest_minecart",
                        "command_block_minecart",
                        "furnace_minecart",
                        "hopper_minecart",
                        "minecart",
                        "spawner_minecart",
                        "tnt_minecart",
                    ]
                );
                let boats = listed(Rule::Boat);
                assert!(boats.contains(&"oak_boat") && boats.contains(&"bamboo_chest_raft"));
                // Eleven woods (the newest is 26.4's), each with and without a chest.
                assert_eq!(boats.len(), 22, "{boats:?}");
                assert!(listed(Rule::Top).contains(&"happy_ghast"));
            });
        }
    }
}
