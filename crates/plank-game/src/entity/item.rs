//! Item entities: spawn, simple physics, pickup and despawn (D26).
//!
//! [`ItemEntity`] is vanilla's `ItemEntity` reduced to what M7 needs. The application owns the
//! entity ids, the tracker and the chunk storage; this module owns the state, one tick of
//! movement ([`ItemEntity::tick`]), pickup ([`ItemEntity::try_pickup`]), the disk form
//! ([`ItemEntity::from_nbt`], [`ItemEntity::to_nbt`]) and the spawn rules of the places that
//! create items ([`pop_resource`], [`player_drop`], [`container_scatter`]).
//!
//! # What is simplified (known differences, design §5)
//!
//! * **Movement**: gravity 0.04, air drag 0.98, ground friction (block friction × 0.98) and a
//!   per-axis sweep (Y first, then the horizontal axes, the larger one first) against the
//!   extracted collision boxes of the blocks around the item. The boxes come from
//!   `plank_data::physics` without the random offset of offset blocks; shapes vanilla computes
//!   from entities or neighbours use their stored shape. No step-up (items have none), no
//!   fluids (water and lava neither slow nor lift items), no block speed factor (soul sand,
//!   honey), no bounce (slime blocks, beds), no supporting-block search (friction is read from
//!   the block 0.999999 below the item, vanilla's fallback).
//! * **Stuck items**: an item whose box overlaps a block is pushed towards the nearest free
//!   side and moves without collision that tick, as vanilla's `moveTowardsClosestSpace`.
//! * **No merging** of nearby stacks (binding D26), no hopper pickup, no damage (fire, lava,
//!   cacti, explosions), no bobbing, no activation range (Paper ticks far items less often).
//! * Randomness comes from one [`JavaRandom`] per level instead of one per entity: the
//!   distributions are vanilla's, the sequences are not.
//! * A partial pickup leaves the rest in the entity without marking the synched data dirty,
//!   like vanilla (the stack is shrunk in place), so the client, which shrinks its copy by the
//!   `take_item_entity` amount (the count before the pickup), drops the entity until it is
//!   paired again.

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `ItemEntity.LIFETIME` (Spigot's default `item-despawn-rate`).
pub const LIFETIME: i32 = 6000;
/// A pickup delay that never runs out (`INFINITE_PICKUP_DELAY`).
pub const INFINITE_PICKUP_DELAY: i32 = 32767;
/// An age that never advances (`INFINITE_LIFETIME`).
pub const INFINITE_LIFETIME: i32 = -32768;
/// `setDefaultPickUpDelay`: block drops and most spawns.
pub const DEFAULT_PICKUP_DELAY: i32 = 10;
/// `createItemStackToDrop`: items a player drops or throws.
pub const THROWN_PICKUP_DELAY: i32 = 40;
/// `ItemEntity.DEFAULT_HEALTH`.
pub const DEFAULT_HEALTH: i16 = 5;
/// `getDefaultGravity`.
pub const GRAVITY: f64 = 0.04;
/// `Entity.getAirDrag`.
pub const AIR_DRAG: f32 = 0.98;
/// Width and height of an item's box (`sized(0.25F, 0.25F)`).
pub const SIZE: f64 = 0.25;
/// Synched data index of the stack (`DATA_ITEM`, after the eight `Entity` values).
pub const DATA_ITEM: u8 = 8;
/// Default block friction (`BlockBehaviour.Properties.friction`).
const DEFAULT_FRICTION: f32 = 0.6;
/// Vanilla's collision epsilon (`Shapes.collide`, `VoxelShape.collideX`).
const EPSILON: f64 = 1.0E-7;

// =============================================================================================
// Randomness
// =============================================================================================

/// `java.util.Random` / vanilla's `LegacyRandomSource`: a 48-bit linear congruential generator.
#[derive(Debug, Clone)]
pub struct JavaRandom {
    seed: i64,
}

impl JavaRandom {
    const MULTIPLIER: i64 = 0x5_DEEC_E66D;
    const MASK: i64 = (1 << 48) - 1;

    /// A generator with Java's seed scrambling.
    pub const fn new(seed: i64) -> Self {
        Self {
            seed: (seed ^ Self::MULTIPLIER) & Self::MASK,
        }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = (self.seed.wrapping_mul(Self::MULTIPLIER).wrapping_add(0xB)) & Self::MASK;
        // At most 32 bits survive the shift; Java reinterprets them as an int.
        #[allow(clippy::cast_possible_truncation)]
        let value = (self.seed >> (48 - bits)) as i32;
        value
    }

    /// `nextInt(bound)` for a positive bound (0 otherwise).
    pub fn next_int(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        if bound.cast_unsigned().is_power_of_two() {
            let r = i64::from(self.next(31));
            // The product is below 2^62; the shift leaves a value below `bound`.
            #[allow(clippy::cast_possible_truncation)]
            let value = ((i64::from(bound) * r) >> 31) as i32;
            return value;
        }
        loop {
            let bits = self.next(31);
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                return value;
            }
        }
    }

    /// `nextFloat`: 24 random bits in `[0, 1)`.
    pub fn next_float(&mut self) -> f32 {
        // 24 bits are exact in a float.
        #[allow(clippy::cast_precision_loss)]
        let value = self.next(24) as f32 / (1 << 24) as f32;
        value
    }

    /// `nextDouble`: 53 random bits in `[0, 1)`.
    pub fn next_double(&mut self) -> f64 {
        let high = i64::from(self.next(26));
        let low = i64::from(self.next(27));
        // 53 bits are exact in a double.
        #[allow(clippy::cast_precision_loss)]
        let value = ((high << 27) + low) as f64 * (1.0 / (1_i64 << 53) as f64);
        value
    }

    /// `Mth.nextDouble(random, min, max)`.
    pub fn next_double_between(&mut self, min: f64, max: f64) -> f64 {
        if min >= max {
            min
        } else {
            self.next_double() * (max - min) + min
        }
    }

    /// `RandomSource.triangle(mode, deviation)`.
    pub fn triangle(&mut self, mode: f64, deviation: f64) -> f64 {
        mode + deviation * (self.next_double() - self.next_double())
    }
}

/// `Mth.sin`: vanilla's 65536-entry float table.
pub fn mth_sin(value: f32) -> f32 {
    table_sin(value * 10430.378)
}

/// `Mth.cos`: the same table, a quarter turn later.
pub fn mth_cos(value: f32) -> f32 {
    table_sin(value * 10430.378 + 16384.0)
}

fn table_sin(scaled: f32) -> f32 {
    // Java's `(int)` of a float saturates and maps NaN to 0, like `as`.
    #[allow(clippy::cast_possible_truncation)]
    let index = (scaled as i32) & 0xFFFF;
    // `(float) Math.sin(i * PI * 2 / 65536)`.
    #[allow(clippy::cast_possible_truncation)]
    let value = (f64::from(index) * std::f64::consts::PI * 2.0 / 65536.0).sin() as f32;
    value
}

// =============================================================================================
// Spawning
// =============================================================================================

/// Where and how an item entity starts.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnSpec {
    /// Position (the bottom centre of the box).
    pub pos: [f64; 3],
    /// Initial motion.
    pub motion: [f64; 3],
    /// Ticks before it can be picked up.
    pub pickup_delay: i32,
    /// UUID of the entity that threw it (`Thrower`).
    pub thrower: Option<u128>,
}

/// The motion `new ItemEntity(level, x, y, z, stack)` gives: a small random horizontal push
/// and 0.2 up.
pub fn default_motion(random: &mut JavaRandom) -> [f64; 3] {
    let x = random.next_double() * 0.2 - 0.1;
    let z = random.next_double() * 0.2 - 0.1;
    [x, 0.2, z]
}

/// `Block.popResource`: a block drop at a random point within a quarter block of the block's
/// centre (lowered by half the item's height), with the default motion and pickup delay.
pub fn pop_resource(pos: BlockPos, random: &mut JavaRandom) -> SpawnSpec {
    let half_height = SIZE / 2.0;
    let x = f64::from(pos.x) + 0.5 + random.next_double_between(-0.25, 0.25);
    let y = f64::from(pos.y) + 0.5 + random.next_double_between(-0.25, 0.25) - half_height;
    let z = f64::from(pos.z) + 0.5 + random.next_double_between(-0.25, 0.25);
    SpawnSpec {
        pos: [x, y, z],
        motion: default_motion(random),
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    }
}

/// `LivingEntity.createItemStackToDrop` for a player: at the hand (eye height − 0.3), pickup
/// delay 40, the thrower recorded (pass it only when thrown from the hand); thrown along the
/// look direction, or in a random horizontal direction when `randomly` (death drops).
///
/// `eye_y` is the absolute eye height (`pos.y + 1.62` standing).
pub fn player_drop(
    pos: [f64; 3],
    eye_y: f64,
    look: (f32, f32),
    randomly: bool,
    thrower: Option<u128>,
    random: &mut JavaRandom,
) -> SpawnSpec {
    let (yaw, pitch) = look;
    // The constructor's random motion is drawn, then replaced.
    let _ = default_motion(random);
    let motion = if randomly {
        let power = random.next_float() * 0.5;
        let direction = random.next_float() * std::f32::consts::TAU;
        [
            f64::from(-mth_sin(direction) * power),
            f64::from(0.2_f32),
            f64::from(mth_cos(direction) * power),
        ]
    } else {
        let to_radians = std::f32::consts::PI / 180.0;
        let sin_x = mth_sin(pitch * to_radians);
        let cos_x = mth_cos(pitch * to_radians);
        let sin_y = mth_sin(yaw * to_radians);
        let cos_y = mth_cos(yaw * to_radians);
        let direction = random.next_float() * std::f32::consts::TAU;
        let power = 0.02 * random.next_float();
        let spread = (random.next_float() - random.next_float()) * 0.1;
        [
            f64::from(-sin_y * cos_x * 0.3) + f64::from(direction).cos() * f64::from(power),
            f64::from(-sin_x * 0.3 + 0.1 + spread),
            f64::from(cos_y * cos_x * 0.3) + f64::from(direction).sin() * f64::from(power),
        ]
    };
    SpawnSpec {
        pos: [pos[0], eye_y - f64::from(0.3_f32), pos[2]],
        motion,
        pickup_delay: THROWN_PICKUP_DELAY,
        thrower,
    }
}

/// `Containers.dropItemStack`: splits `stack` into pieces of 10–30 items, all spawned at one
/// random point of the block containing `at`, each with a triangular random motion and no
/// pickup delay (vanilla sets none here).
pub fn container_scatter(
    at: [f64; 3],
    mut stack: ItemStack,
    random: &mut JavaRandom,
) -> Vec<(SpawnSpec, ItemStack)> {
    let span = 1.0 - SIZE;
    let half = SIZE / 2.0;
    let x = at[0].floor() + random.next_double() * span + half;
    let y = at[1].floor() + random.next_double() * span;
    let z = at[2].floor() + random.next_double() * span + half;
    let deviation = 0.114_850_001_711_398_36;
    let mut out = Vec::new();
    while !stack.is_empty() {
        let piece = stack.split(random.next_int(21) + 10);
        // The constructor's random motion is drawn, then replaced.
        let _ = default_motion(random);
        let motion = [
            random.triangle(0.0, deviation),
            random.triangle(0.2, deviation),
            random.triangle(0.0, deviation),
        ];
        out.push((
            SpawnSpec {
                pos: [x, y, z],
                motion,
                pickup_delay: 0,
                thrower: None,
            },
            piece,
        ));
    }
    out
}

// =============================================================================================
// World access
// =============================================================================================

/// The blocks an item collides with.
pub trait BlockGetter {
    /// The state at `pos` (air when unloaded or outside the world).
    fn block_state(&self, pos: BlockPos) -> u16;
    /// The lowest block Y of the level (items 64 blocks below it are removed).
    fn min_y(&self) -> i32;
}

impl<T: BlockWorld + ?Sized> BlockGetter for T {
    fn block_state(&self, pos: BlockPos) -> u16 {
        self.state(pos)
    }

    fn min_y(&self) -> i32 {
        BlockWorld::min_y(self)
    }
}

/// What a collector's inventory offers to pickup. Package I's player inventory implements it
/// (the application adapts it); tests use a fixed-capacity stand-in.
pub trait PickupTarget {
    /// `Inventory.add`: moves as much of `stack` as fits into the inventory, shrinking it, and
    /// returns vanilla's result (`true` when anything was taken; a creative player with no
    /// room also returns `true` and empties the stack).
    fn add_item(&mut self, stack: &mut ItemStack) -> bool;
}

/// Block friction (`Block.getFriction`): ice 0.98, blue ice 0.989, slime 0.8, else 0.6.
pub fn block_friction(state: u16) -> f32 {
    match plank_data::blocks::block_of_state(state).map(|b| b.name) {
        Some("minecraft:ice" | "minecraft:packed_ice" | "minecraft:frosted_ice") => 0.98,
        Some("minecraft:blue_ice") => 0.989,
        Some("minecraft:slime_block") => 0.8,
        _ => DEFAULT_FRICTION,
    }
}

fn collision_boxes(state: u16) -> &'static [Aabb] {
    plank_data::physics::state(state).map_or(&[], |p| p.collision_shape())
}

fn is_full_collision(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| p.full_collision)
}

/// `Mth.floor` of a coordinate, saturating like Java.
#[allow(clippy::cast_possible_truncation)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

/// The collision boxes (absolute) of every block that may touch `area`.
fn boxes_around(blocks: &dyn BlockGetter, area: &Aabb) -> Vec<Aabb> {
    let mut out = Vec::new();
    // One extra block below and around: fences and walls reach 1.5 blocks up.
    for y in floor(area[1] - EPSILON) - 1..=floor(area[4] + EPSILON) {
        for z in floor(area[2] - EPSILON) - 1..=floor(area[5] + EPSILON) + 1 {
            for x in floor(area[0] - EPSILON) - 1..=floor(area[3] + EPSILON) + 1 {
                let state = blocks.block_state(BlockPos::new(x, y, z));
                let (fx, fy, fz) = (f64::from(x), f64::from(y), f64::from(z));
                out.extend(collision_boxes(state).iter().map(|b| {
                    [
                        b[0] + fx,
                        b[1] + fy,
                        b[2] + fz,
                        b[3] + fx,
                        b[4] + fy,
                        b[5] + fz,
                    ]
                }));
            }
        }
    }
    out
}

fn intersects(a: &Aabb, b: &Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// `Shapes.collide` along `axis` (0 x, 1 y, 2 z) for box shapes: how far `moving` can travel
/// before touching one of `boxes`.
fn clip_axis(axis: usize, moving: &Aabb, boxes: &[Aabb], mut distance: f64) -> f64 {
    let (b_axis, c_axis) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    for shape in boxes {
        if distance.abs() < EPSILON {
            return 0.0;
        }
        let overlaps =
            |o: usize| shape[o] < moving[o + 3] - EPSILON && shape[o + 3] > moving[o] + EPSILON;
        if !overlaps(b_axis) || !overlaps(c_axis) {
            continue;
        }
        if distance > 0.0 && shape[axis] >= moving[axis + 3] - EPSILON {
            distance = distance.min(shape[axis] - moving[axis + 3]);
        } else if distance < 0.0 && shape[axis + 3] <= moving[axis] + EPSILON {
            distance = distance.max(shape[axis + 3] - moving[axis]);
        }
    }
    if distance.abs() < EPSILON {
        0.0
    } else {
        distance
    }
}

fn offset(aabb: &Aabb, d: [f64; 3]) -> Aabb {
    [
        aabb[0] + d[0],
        aabb[1] + d[1],
        aabb[2] + d[2],
        aabb[3] + d[0],
        aabb[4] + d[1],
        aabb[5] + d[2],
    ]
}

/// `Entity.collideWithShapes`: Y first, then the horizontal axes, the larger one first.
fn collide(moving: &Aabb, movement: [f64; 3], boxes: &[Aabb]) -> [f64; 3] {
    let order: [usize; 3] = if movement[0].abs() < movement[2].abs() {
        [1, 2, 0]
    } else {
        [1, 0, 2]
    };
    let mut resolved = [0.0; 3];
    for axis in order {
        if movement[axis] != 0.0 {
            resolved[axis] = clip_axis(axis, &offset(moving, resolved), boxes, movement[axis]);
        }
    }
    resolved
}

/// `Mth.equal`: within 1e-5 (a float literal).
fn mth_equal(a: f64, b: f64) -> bool {
    (b - a).abs() < f64::from(1.0e-5_f32)
}

fn length_sqr(v: [f64; 3]) -> f64 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

// =============================================================================================
// The entity
// =============================================================================================

/// What happened to an item during one tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickResult {
    /// Still alive.
    Alive,
    /// Removed: its stack was empty, it fell 64 blocks below the world or it reached its
    /// lifetime (`discard`).
    Discarded,
}

/// One `minecraft:item` entity.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // vanilla's independent entity flags
pub struct ItemEntity {
    /// UUID.
    pub uuid: u128,
    /// Position: the bottom centre of the box.
    pub pos: [f64; 3],
    /// Motion in blocks per tick.
    pub motion: [f64; 3],
    /// Yaw (random at spawn).
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
    /// On the ground after the last move.
    pub on_ground: bool,
    /// The last move was stopped vertically.
    pub vertical_collision: bool,
    /// The last move was stopped horizontally.
    pub horizontal_collision: bool,
    /// The stack (never empty while alive).
    stack: ItemStack,
    /// `age`: ticks lived, saved as `Age`.
    pub age: i32,
    /// `pickupDelay`.
    pub pickup_delay: i32,
    /// `health`.
    pub health: i16,
    /// `target` (`Owner`): only this player may pick the item up.
    pub owner: Option<u128>,
    /// `Thrower`.
    pub thrower: Option<u128>,
    /// `NoGravity`.
    pub no_gravity: bool,
    /// `Entity.tickCount` (not saved).
    pub tick_count: i32,
    /// `needsSync`: the tracker must send this tick's state.
    pub needs_sync: bool,
    /// The stack changed since the tracker last synced it (synched data dirty).
    pub data_dirty: bool,
    /// The loaded compound (keys Plank does not own are written back unchanged); empty for a
    /// new item.
    loaded: Compound,
}

impl ItemEntity {
    /// A new item (`addFreshEntity`): the stack is dirty data, so the tracker sends it again
    /// after pairing, like vanilla.
    pub fn new(uuid: u128, stack: ItemStack, spawn: &SpawnSpec, yaw: f32) -> Self {
        Self {
            uuid,
            pos: spawn.pos,
            motion: spawn.motion,
            yaw,
            pitch: 0.0,
            on_ground: false,
            vertical_collision: false,
            horizontal_collision: false,
            stack,
            age: 0,
            pickup_delay: spawn.pickup_delay,
            health: DEFAULT_HEALTH,
            owner: None,
            thrower: spawn.thrower,
            no_gravity: false,
            tick_count: 0,
            needs_sync: false,
            data_dirty: true,
            loaded: Compound::new(),
        }
    }

    /// The stack.
    pub fn stack(&self) -> &ItemStack {
        &self.stack
    }

    /// Replaces the stack (`setItem`), marking the synched data dirty.
    pub fn set_stack(&mut self, stack: ItemStack) {
        self.stack = stack;
        self.data_dirty = true;
    }

    /// The box.
    pub fn bounding_box(&self) -> Aabb {
        let half = SIZE / 2.0;
        [
            self.pos[0] - half,
            self.pos[1],
            self.pos[2] - half,
            self.pos[0] + half,
            self.pos[1] + SIZE,
            self.pos[2] + half,
        ]
    }

    /// The block containing the position.
    pub fn block_pos(&self) -> BlockPos {
        BlockPos::new(floor(self.pos[0]), floor(self.pos[1]), floor(self.pos[2]))
    }

    /// Whether the item is gone (picked up entirely or never filled).
    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// One `ItemEntity.tick`, `tickCount` advanced first like the level does. `id` is the
    /// entity id (vanilla staggers resting items by it); `random` serves the push out of
    /// blocks.
    pub fn tick(
        &mut self,
        id: i32,
        blocks: &dyn BlockGetter,
        random: &mut JavaRandom,
    ) -> TickResult {
        self.tick_count = self.tick_count.wrapping_add(1);
        if self.stack.is_empty() {
            return TickResult::Discarded;
        }
        // `Entity.baseTick`: below the world (`onBelowWorld`).
        if self.pos[1] < f64::from(blocks.min_y()) - 64.0 {
            return TickResult::Discarded;
        }
        if self.pickup_delay > 0 && self.pickup_delay != INFINITE_PICKUP_DELAY {
            self.pickup_delay -= 1;
        }
        let old_motion = self.motion;
        if !self.no_gravity {
            self.motion[1] -= GRAVITY;
        }

        // `noPhysics`: inside a block, push towards the closest free side.
        let b = self.bounding_box();
        let deflated = [
            b[0] + EPSILON,
            b[1] + EPSILON,
            b[2] + EPSILON,
            b[3] - EPSILON,
            b[4] - EPSILON,
            b[5] - EPSILON,
        ];
        let no_physics = boxes_around(blocks, &deflated)
            .iter()
            .any(|b| intersects(b, &deflated));
        if no_physics {
            let centre_y = f64::midpoint(deflated[1], deflated[4]);
            self.move_towards_closest_space(blocks, [self.pos[0], centre_y, self.pos[2]], random);
        }

        let horizontal_sqr = self.motion[0] * self.motion[0] + self.motion[2] * self.motion[2];
        let rests = self.on_ground
            && horizontal_sqr <= f64::from(1.0e-5_f32)
            && self.tick_count.wrapping_add(id) % 4 != 0;
        if !rests {
            self.move_by(blocks, no_physics);
            let mut ground = AIR_DRAG;
            if self.on_ground {
                let below = BlockPos::new(
                    floor(self.pos[0]),
                    floor(self.pos[1] - f64::from(0.999_999_f32)),
                    floor(self.pos[2]),
                );
                ground *= block_friction(blocks.block_state(below));
            }
            let (ground, drag) = (f64::from(ground), f64::from(AIR_DRAG));
            self.motion = [
                self.motion[0] * ground,
                self.motion[1] * drag,
                self.motion[2] * ground,
            ];
            if self.on_ground && self.motion[1] < 0.0 {
                self.motion[1] *= -0.5;
            }
        }
        // No merging (D26): vanilla would look for neighbours here every 2 or 40 ticks.
        if self.age != INFINITE_LIFETIME {
            self.age += 1;
        }
        let change = length_sqr([
            self.motion[0] - old_motion[0],
            self.motion[1] - old_motion[1],
            self.motion[2] - old_motion[2],
        ]);
        if change > 0.01 {
            self.needs_sync = true;
        }
        if self.age >= LIFETIME {
            return TickResult::Discarded;
        }
        TickResult::Alive
    }

    /// `Entity.moveTowardsClosestSpace`.
    fn move_towards_closest_space(
        &mut self,
        blocks: &dyn BlockGetter,
        at: [f64; 3],
        random: &mut JavaRandom,
    ) {
        let pos = BlockPos::new(floor(at[0]), floor(at[1]), floor(at[2]));
        let delta = [
            at[0] - f64::from(pos.x),
            at[1] - f64::from(pos.y),
            at[2] - f64::from(pos.z),
        ];
        // (axis, step) for north, south, west, east, up.
        let directions: [(usize, i32); 5] = [(2, -1), (2, 1), (0, -1), (0, 1), (1, 1)];
        let mut best = (1, 1);
        let mut closest = f64::MAX;
        for (axis, step) in directions {
            let mut neighbour = [pos.x, pos.y, pos.z];
            neighbour[axis] += step;
            let neighbour = BlockPos::new(neighbour[0], neighbour[1], neighbour[2]);
            if is_full_collision(blocks.block_state(neighbour)) {
                continue;
            }
            let d = if step > 0 {
                1.0 - delta[axis]
            } else {
                delta[axis]
            };
            if d < closest {
                closest = d;
                best = (axis, step);
            }
        }
        let speed = random.next_float() * 0.2 + 0.1;
        let step = if best.1 > 0 { 1.0_f32 } else { -1.0 };
        let mut motion = self.motion.map(|m| m * 0.75);
        motion[best.0] = f64::from(step * speed);
        self.motion = motion;
    }

    /// `Entity.move(SELF, motion)` without step-up, piston or stuck-speed handling.
    fn move_by(&mut self, blocks: &dyn BlockGetter, no_physics: bool) {
        let delta = self.motion;
        if no_physics {
            for (p, d) in self.pos.iter_mut().zip(delta) {
                *p += d;
            }
            self.horizontal_collision = false;
            self.vertical_collision = false;
            return;
        }
        let aabb = self.bounding_box();
        let movement = if length_sqr(delta) == 0.0 {
            delta
        } else {
            let swept = [
                aabb[0] + delta[0].min(0.0),
                aabb[1] + delta[1].min(0.0),
                aabb[2] + delta[2].min(0.0),
                aabb[3] + delta[0].max(0.0),
                aabb[4] + delta[1].max(0.0),
                aabb[5] + delta[2].max(0.0),
            ];
            collide(&aabb, delta, &boxes_around(blocks, &swept))
        };
        let moved = length_sqr(movement);
        if moved > EPSILON || length_sqr(delta) - moved < EPSILON {
            for (p, m) in self.pos.iter_mut().zip(movement) {
                *p += m;
            }
        }
        let x_collision = !mth_equal(delta[0], movement[0]);
        let z_collision = !mth_equal(delta[2], movement[2]);
        self.horizontal_collision = x_collision || z_collision;
        let moved_vertically = delta[1].abs() > 0.0;
        if moved_vertically {
            // Vanilla compares exactly: any clipping counts.
            #[allow(clippy::float_cmp)]
            let clipped = delta[1] != movement[1];
            self.vertical_collision = clipped;
            self.on_ground = self.vertical_collision && delta[1] < 0.0;
        }
        // `restituteMovementAfterCollisions` for an entity that never bounces.
        if x_collision {
            self.motion[0] = 0.0;
        }
        if z_collision {
            self.motion[2] = 0.0;
        }
        if moved_vertically && self.vertical_collision {
            self.motion[1] = 0.0;
        }
    }

    /// `ItemEntity.playerTouch` (Paper with no plugins): when the delay is over and the owner
    /// rule allows `collector`, offers the stack to `target`. Returns the count to report in
    /// `take_item_entity` (the count **before** the pickup, like vanilla) when anything was
    /// taken; the item is then empty (to be removed) when everything was.
    pub fn try_pickup(&mut self, collector: u128, target: &mut dyn PickupTarget) -> Option<i32> {
        if self.pickup_delay != 0 || self.stack.is_empty() {
            return None;
        }
        if self.owner.is_some_and(|owner| owner != collector) {
            return None;
        }
        let original = self.stack.count();
        let mut stack = self.stack.clone();
        if !target.add_item(&mut stack) {
            return None;
        }
        // Shrunk in place in vanilla: the synched data is not marked dirty.
        self.stack = stack;
        Some(original)
    }

    // =========================================================================================
    // Disk form
    // =========================================================================================

    /// Reads a stored `minecraft:item` entity whose `Item` decodes to a non-empty stack and
    /// whose `Pos` is valid; anything else (`None`) stays an opaque entity (D19, D27). A
    /// missing `UUID` reads as 0 (the caller assigns one).
    pub fn from_nbt(entity: &Compound) -> Option<Self> {
        if entity.string("id") != Some("minecraft:item") {
            return None;
        }
        let stack = ItemStack::from_nbt(entity.compound("Item")?).ok()?;
        if stack.is_empty() {
            return None;
        }
        let vec3 = |key: &str| -> Option<[f64; 3]> {
            match entity.numbers(key)?.as_slice() {
                [x, y, z] if x.is_finite() && y.is_finite() && z.is_finite() => Some([*x, *y, *z]),
                _ => None,
            }
        };
        let pos = vec3("Pos")?;
        // Rotations are floats on disk.
        #[allow(clippy::cast_possible_truncation)]
        let (yaw, pitch) = match entity.numbers("Rotation").as_deref() {
            Some([yaw, pitch]) => (*yaw as f32, *pitch as f32),
            _ => (0.0, 0.0),
        };
        Some(Self {
            uuid: read_uuid(entity, "UUID").unwrap_or(0),
            pos,
            motion: vec3("Motion").unwrap_or([0.0; 3]),
            yaw,
            pitch,
            on_ground: entity.boolean("OnGround").unwrap_or(false),
            vertical_collision: false,
            horizontal_collision: false,
            stack,
            age: i32::from(entity.short("Age").unwrap_or(0)),
            pickup_delay: i32::from(entity.short("PickupDelay").unwrap_or(0)),
            health: entity.short("Health").unwrap_or(DEFAULT_HEALTH),
            owner: read_uuid(entity, "Owner"),
            thrower: read_uuid(entity, "Thrower"),
            no_gravity: entity.boolean("NoGravity").unwrap_or(false),
            tick_count: 0,
            needs_sync: false,
            data_dirty: false,
            loaded: entity.clone(),
        })
    }

    /// The disk form. A loaded item keeps every key it was loaded with and gets its owned keys
    /// (`Pos`, `Motion`, `Rotation`, `OnGround`, `Health`, `Age`, `PickupDelay`, `Item`, and
    /// `UUID` when it had none) rewritten in place; a new item gets vanilla's key set
    /// (`Entity.saveWithoutId` plus `ItemEntity.addAdditionalSaveData`; Paper's own `Paper.*`
    /// and `Bukkit.*` keys are not written). `None` when the stack cannot be encoded.
    pub fn to_nbt(&self) -> Option<Compound> {
        let item = self.stack.to_nbt().ok()?;
        let doubles = |v: [f64; 3]| Tag::List(v.iter().map(|&c| Tag::Double(c)).collect());
        let rotation = Tag::List(vec![Tag::Float(self.yaw), Tag::Float(self.pitch)]);
        // Saved as shorts, like vanilla's `(short)` casts.
        #[allow(clippy::cast_possible_truncation)]
        let (age, delay) = (self.age as i16, self.pickup_delay as i16);
        if !self.loaded.is_empty() {
            let mut out = self.loaded.clone();
            out.insert("Pos", doubles(self.pos));
            out.insert("Motion", doubles(self.motion));
            out.insert("Rotation", rotation);
            out.insert("OnGround", self.on_ground);
            if !out.contains_key("UUID") {
                out.insert("UUID", uuid_tag(self.uuid));
            }
            out.insert("Health", self.health);
            out.insert("Age", age);
            out.insert("PickupDelay", delay);
            out.insert("Item", item);
            return Some(out);
        }
        let mut out = Compound::new()
            .with("id", "minecraft:item")
            .with("Pos", doubles(self.pos))
            .with("Motion", doubles(self.motion))
            .with("Rotation", rotation)
            .with("fall_distance", 0.0_f64)
            .with("Fire", -1_i16)
            .with("Air", 300_i16)
            .with("OnGround", self.on_ground)
            .with("Invulnerable", false)
            .with("PortalCooldown", 0_i32)
            .with("UUID", uuid_tag(self.uuid));
        if self.no_gravity {
            out.insert("NoGravity", true);
        }
        out.insert("Health", self.health);
        out.insert("Age", age);
        out.insert("PickupDelay", delay);
        if let Some(thrower) = self.thrower {
            out.insert("Thrower", uuid_tag(thrower));
        }
        if let Some(owner) = self.owner {
            out.insert("Owner", uuid_tag(owner));
        }
        out.insert("Item", item);
        Some(out)
    }
}

/// `UUIDUtil.CODEC`: four ints, most significant first.
pub fn uuid_tag(uuid: u128) -> Tag {
    // Each part is 32 bits of the value, reinterpreted as a Java int.
    #[allow(clippy::cast_possible_truncation)]
    let parts = [
        (uuid >> 96) as u32,
        (uuid >> 64) as u32,
        (uuid >> 32) as u32,
        uuid as u32,
    ];
    Tag::IntArray(parts.iter().map(|p| p.cast_signed()).collect())
}

fn read_uuid(entity: &Compound, key: &str) -> Option<u128> {
    match entity.int_array(key)? {
        parts @ [_, _, _, _] => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
