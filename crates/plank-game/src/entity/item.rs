//! Item entities (M10 design D13; M7 D26 for spawning and pickup).
//!
//! An item is a record of the [`crate::entity::store::EntityStore`]: its common fields
//! (position, motion, rotation, flags, fire, the physics memory) live in the
//! [`EntityBase`], its own (`Item`, `Age`, `PickupDelay`, `Health`, `Owner`, `Thrower`) in
//! [`ItemEntity`]. This module owns the item's tick ([`tick`], [`inactive_tick`]), its damage
//! ([`hurt`], [`lava_hurt`]), merging, the player's pickup rule ([`try_pickup`]), the kind's
//! disk keys ([`ItemEntity::from_nbt`]) and the spawn rules of the places that create items
//! ([`pop_resource`], [`player_drop`], [`container_scatter`]).
//!
//! # The tick (`ItemEntity.tick`, D13)
//!
//! 1. An empty stack is discarded.
//! 2. `baseTick`: the first fluid update (water and lava heights and pushes, CF's
//!    [`fluid::update_fluid_state`]), burning (an `on_fire` hurt of 1 every 20 fire ticks unless
//!    in lava, then one fire tick less; fire-immune items lose 4), the out-of-world discard
//!    64 blocks below the level, the shared on-fire flag.
//! 3. The pickup delay counts down (never from [`INFINITE_PICKUP_DELAY`]).
//! 4. In water deeper than 0.1 the motion floats (lateral × 0.99, +5e-4 up below 0.06), in
//!    lava (× 0.95, the same lift), else gravity 0.04.
//! 5. `noPhysics`: a box (deflated by 1e-7) that collides is pushed towards the closest free
//!    side and moves without collisions this tick.
//! 6. When it rests (on the ground, lateral motion² ≤ 1e-5 and `(tick_count + id) % 4 != 0`)
//!    only the block contact pass runs, over the moves the last pass used; otherwise:
//!    `Entity.move` ([`movement::move_with`]), the block contact pass
//!    ([`inside::apply_effects_from_blocks`]: fire, lava, cactus, the hopper's passive pull),
//!    friction (block friction × 0.98 on the ground, 0.98 otherwise; × 0.98 vertically) and
//!    the ground bounce (a downward motion on the ground × −0.5).
//! 7. Merging every 40 ticks, or every 2 after the block position changed this tick
//!    (`tick_count % n == 0`, S3): the mergeable partners in the box inflated by (0.5, 0, 0.5),
//!    in query order; the smaller stack is absorbed into the larger, a tie absorbs this item;
//!    the survivor keeps the larger pickup delay and the smaller age; the absorbed item is
//!    discarded at once.
//! 8. The age counts (never from [`INFINITE_LIFETIME`]).
//! 9. The second fluid update; being in a fluid or a motion change above 0.1 asks the tracker
//!    for a sync (`needsSync`).
//! 10. At [`LIFETIME`] the item is discarded.
//!
//! Paper's inactive tick ([`inactive_tick`], activation range) only counts the pickup delay
//! and the age and despawns.
//!
//! # Known differences (design §5)
//!
//! * The bob offset is client-only and not drawn; every draw comes from the level's entity
//!   random (`WorldContext::entity_random`), not a random per entity.
//! * Mob damage sources and `mob_griefing` do not exist in M10 (no mobs); the game event of a
//!   hurt is not emitted.
//! * A partial pickup shrinks the stack without marking the synched data dirty, like vanilla;
//!   the stored synched value keeps the old count until the next change.

use std::sync::OnceLock;

use plank_items::{ComponentType, ComponentValue, ItemStack, ItemStackTemplate};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::data::DataValue;
use super::physics::collide::no_collision;
use super::physics::fluid::{self, FluidHeights};
use super::physics::inside;
use super::physics::movement::{self, MotionKind, MoveFacts, MoverType};
use super::physics::shapes::CollisionContext;
use super::{
    Entity, EntityBase, EntityKind, EntityRef, RemovalReason, add_fresh_entity, remove_entity,
};
use crate::living::damage::DamageSource;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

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
/// Synched data index of the shared flags (`DATA_SHARED_FLAGS_ID`; bit 0 on fire).
const DATA_SHARED_FLAGS: u8 = 0;
/// The merge box's lateral inflation (Paper's default `merge-radius.item`).
const MERGE_RADIUS: f64 = 0.5;
/// `igniteForSeconds(15)` of lava.
const LAVA_FIRE_TICKS: i32 = 300;

// =============================================================================================
// Randomness
// =============================================================================================

pub use crate::util::java_random::JavaRandom;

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

/// The yaw `new ItemEntity(...)` gives, after the entity's UUID: the field initializer
/// `bobOffs` draws one float first (`nextFloat * PI * 2`), then the constructor draws the yaw
/// (`nextFloat * 360`). Returns the yaw.
pub fn constructor_yaw(random: &mut JavaRandom) -> f32 {
    let _bob_offs = random.next_float() * std::f32::consts::PI * 2.0;
    random.next_float() * 360.0
}

/// The motion `new ItemEntity(level, x, y, z, stack)` gives: a small random lateral push
/// and 0.2 up.
pub fn default_motion(random: &mut JavaRandom) -> [f64; 3] {
    let x = random.next_double() * 0.2 - 0.1;
    let z = random.next_double() * 0.2 - 0.1;
    [x, 0.2, z]
}

/// A [`SpawnSpec::motion`] that is not set yet: the spawner draws the constructor's random
/// motion ([`default_motion`]) itself, after the UUID and the yaw, as `new ItemEntity` does.
pub const RANDOM_MOTION: [f64; 3] = [f64::NAN; 3];

/// `Block.popResource`: a block drop at a random point within a quarter block of the block's
/// centre (lowered by half the item's height; the three draws come from the level random
/// `random`), with the constructor's random motion ([`RANDOM_MOTION`]) and the default pickup
/// delay.
pub fn pop_resource(
    pos: BlockPos,
    random: &mut dyn crate::loot::random::RandomSource,
) -> SpawnSpec {
    let half_height = SIZE / 2.0;
    // One jittered centre coordinate per axis; draw order matters: x, then y, then z.
    let mut near_centre =
        |axis: i32| f64::from(axis) + 0.5 + random.next_double_between(-0.25, 0.25);
    let east = near_centre(pos.x);
    let up = near_centre(pos.y) - half_height;
    let north = near_centre(pos.z);
    SpawnSpec {
        pos: [east, up, north],
        motion: RANDOM_MOTION,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    }
}

/// `LivingEntity.createItemStackToDrop` for a player: at the hand (eye height − 0.3), pickup
/// delay 40, the thrower recorded (pass it only when thrown from the hand); thrown along the
/// look direction, or in a random lateral direction when `randomly` (death drops).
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
            f64::from(-crate::util::mth::sin(direction) * power),
            f64::from(0.2_f32),
            f64::from(crate::util::mth::cos(direction) * power),
        ]
    } else {
        let to_radians = std::f32::consts::PI / 180.0;
        let sin_x = crate::util::mth::sin(pitch * to_radians);
        let cos_x = crate::util::mth::cos(pitch * to_radians);
        let sin_y = crate::util::mth::sin(yaw * to_radians);
        let cos_y = crate::util::mth::cos(yaw * to_radians);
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

/// The `minecraft:entity_type` id of `minecraft:item`.
pub fn item_type_id() -> i32 {
    static ID: OnceLock<i32> = OnceLock::new();
    *ID.get_or_init(|| super::types::type_id("minecraft:item").unwrap_or(-1))
}

/// A new item record (`new ItemEntity(level, x, y, z, stack)` with the spawn's motion, pickup
/// delay and thrower, and `yaw`): the stack's synched value is set (dirty), so the tracker
/// sends it again with its first update after pairing (D8, S1).
pub fn new_entity(id: i32, uuid: u128, stack: ItemStack, spawn: &SpawnSpec, yaw: f32) -> Entity {
    #[allow(clippy::cast_possible_truncation, reason = "the box size is a float")]
    let size = SIZE as f32;
    let pos = Vec3::new(spawn.pos[0], spawn.pos[1], spawn.pos[2]);
    let mut base = EntityBase::new(id, uuid, item_type_id(), pos, size, size);
    base.motion = Vec3::new(spawn.motion[0], spawn.motion[1], spawn.motion[2]);
    base.yaw = yaw;
    base.old_yaw = yaw;
    let mut item = ItemEntity::new(ItemStack::EMPTY);
    item.pickup_delay = spawn.pickup_delay;
    item.thrower = spawn.thrower;
    item.set_stack(stack);
    Entity {
        base,
        kind: EntityKind::Item(Box::new(item)),
    }
}

/// `level.addFreshEntity(new ItemEntity(level, x, y, z, stack))` from a domain rule (a spilled
/// shulker box): a fresh id, a UUID and yaw from the entity random, paired at once by the
/// application ([`super::events::EntityEvent::Spawned`]). `None` for an empty stack or an
/// unloaded position.
pub fn spawn(world: &mut dyn BlockWorld, stack: ItemStack, spawn: &SpawnSpec) -> Option<i32> {
    if stack.is_empty() {
        return None;
    }
    let block = BlockPos::new(
        floor(spawn.pos[0]),
        floor(spawn.pos[1]),
        floor(spawn.pos[2]),
    );
    if !world.is_loaded(block) {
        return None;
    }
    let context = world.context();
    let id = context.entity_ids.next();
    let uuid = insecure_uuid(&mut context.entity_random);
    let yaw = constructor_yaw(&mut context.entity_random);
    let mut spawn = spawn.clone();
    if spawn.motion[0].is_nan() {
        spawn.motion = default_motion(&mut context.entity_random);
    }
    Some(add_fresh_entity(
        world,
        new_entity(id, uuid, stack, &spawn, yaw),
    ))
}

// =============================================================================================
// The kind
// =============================================================================================

/// What a collector's inventory offers to pickup. The application adapts the player's
/// inventory; tests use a fixed-capacity stand-in.
pub trait PickupTarget {
    /// `Inventory.add`: moves as much of `stack` as fits into the inventory, shrinking it, and
    /// returns vanilla's result (`true` when anything was taken; a creative player with no
    /// room also returns `true` and empties the stack).
    fn add_item(&mut self, stack: &mut ItemStack) -> bool;
}

/// The fields of a `minecraft:item` beyond the [`EntityBase`] (`ItemEntity`).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemEntity {
    /// The stack (never empty while alive); its synched value is index [`DATA_ITEM`].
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
    /// The stack changed since the tracker last sent it (its synched value is dirty).
    pub data_dirty: bool,
}

impl ItemEntity {
    /// An item holding `stack` with vanilla's field defaults (health 5, age 0, no delay).
    /// The stack is not marked dirty.
    pub fn new(stack: ItemStack) -> Self {
        Self {
            stack,
            age: 0,
            pickup_delay: 0,
            health: DEFAULT_HEALTH,
            owner: None,
            thrower: None,
            data_dirty: false,
        }
    }

    /// The stack.
    pub fn stack(&self) -> &ItemStack {
        &self.stack
    }

    /// The stack, mutable, without marking the synched data dirty (vanilla's in-place
    /// changes: a partial pickup).
    pub fn stack_mut(&mut self) -> &mut ItemStack {
        &mut self.stack
    }

    /// `setItem`: replaces the stack and marks its synched value dirty.
    pub fn set_stack(&mut self, stack: ItemStack) {
        self.stack = stack;
        self.data_dirty = true;
    }

    /// Whether the item is gone (picked up entirely or never filled).
    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// `isMergable` (with `base`'s liveness): alive, a finite pickup delay, an age below the
    /// lifetime (and not infinite) and room in the stack (S3).
    pub fn is_mergeable(&self, base: &EntityBase) -> bool {
        base.is_alive()
            && self.pickup_delay != INFINITE_PICKUP_DELAY
            && self.age != INFINITE_LIFETIME
            && self.age < LIFETIME
            && self.stack.count() < self.stack.max_stack_size()
    }

    /// The kind's keys of a stored `minecraft:item` (`Health`, `Age`, `PickupDelay`, `Owner`,
    /// `Thrower`, `Item`; the common keys are [`super::nbt`]'s). `None` when `Item` does not
    /// decode to a non-empty stack, or the compound is another type: it then stays an opaque
    /// entity (M7 D19, D27). A loaded stack is not dirty.
    pub fn from_nbt(entity: &Compound) -> Option<Self> {
        if entity.string("id").is_some_and(|id| id != "minecraft:item") {
            return None;
        }
        let stack = ItemStack::from_nbt(entity.compound("Item")?).ok()?;
        if stack.is_empty() {
            return None;
        }
        Some(Self::read_keys(entity, stack))
    }

    /// The `/data` load path (`Entity.load` on the live entity, not the chunk decoder): a
    /// missing or unreadable `Item` is the empty stack, as `ItemEntity.readAdditionalSaveData`
    /// reads it; the caller discards an entity whose stack is empty. `None` for another type.
    pub fn loaded_from_nbt(entity: &Compound) -> Option<Self> {
        if entity.string("id").is_some_and(|id| id != "minecraft:item") {
            return None;
        }
        let stack = entity
            .compound("Item")
            .and_then(|nbt| ItemStack::from_nbt(nbt).ok())
            .unwrap_or(ItemStack::EMPTY);
        Some(Self::read_keys(entity, stack))
    }

    /// The kind's keys over `stack`, with `readAdditionalSaveData`'s defaults.
    fn read_keys(entity: &Compound, stack: ItemStack) -> Self {
        Self {
            stack,
            age: i32::from(entity.short("Age").unwrap_or(0)),
            pickup_delay: i32::from(entity.short("PickupDelay").unwrap_or(0)),
            health: entity.short("Health").unwrap_or(DEFAULT_HEALTH),
            owner: read_uuid(entity, "Owner"),
            thrower: read_uuid(entity, "Thrower"),
            data_dirty: false,
        }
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

/// `Mth.floor` of a coordinate, saturating like Java.
#[allow(clippy::cast_possible_truncation)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

fn block_of(pos: Vec3) -> BlockPos {
    BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z))
}

// =============================================================================================
// Record access
// =============================================================================================

/// The item record `id`: its base and its kind fields.
fn item_mut(world: &mut dyn BlockWorld, id: i32) -> Option<(&mut EntityBase, &mut ItemEntity)> {
    match world.context().entities.get_mut(id)? {
        Entity {
            base,
            kind: EntityKind::Item(item),
        } => Some((base, item)),
        _ => None,
    }
}

fn item_ref(world: &dyn BlockWorld, id: i32) -> Option<(&EntityBase, &ItemEntity)> {
    match world.context_ref().entities.get(id)? {
        Entity {
            base,
            kind: EntityKind::Item(item),
        } => Some((base, item)),
        _ => None,
    }
}

/// Whether the item `id` is still in the level.
fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    item_ref(world, id).is_some_and(|(base, _)| base.is_alive())
}

fn discard(world: &mut dyn BlockWorld, id: i32) {
    remove_entity(world, id, RemovalReason::Discarded);
}

// =============================================================================================
// The tick
// =============================================================================================

/// `ItemEntity.tick` of the item `id` (after the level's `commonTick` part); see the module
/// documentation.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let Some((_, item)) = item_ref(world, id) else {
        return;
    };
    if item.is_empty() {
        discard(world, id);
        return;
    }
    // 2. `Entity.tick` → `baseTick`.
    let Some(heights) = base_tick(world, id) else {
        return;
    };
    let Some((base, item)) = item_mut(world, id) else {
        return;
    };
    // 3. The pickup delay.
    if item.pickup_delay > 0 && item.pickup_delay != INFINITE_PICKUP_DELAY {
        item.pickup_delay -= 1;
    }
    // `xo`, `yo`, `zo`.
    base.old_pos = base.pos;
    let old_motion = base.motion;
    // 4. Floating or gravity.
    let deep = f64::from(0.1_f32);
    if heights.water > deep {
        float(&mut base.motion, f64::from(0.99_f32));
    } else if heights.lava > deep {
        float(&mut base.motion, f64::from(0.95_f32));
    } else if !base.no_gravity {
        base.motion.y -= GRAVITY;
    }
    // 5. `noPhysics`.
    let b = base.bounding_box();
    let e = 1.0e-7;
    let deflated = [b[0] + e, b[1] + e, b[2] + e, b[3] - e, b[4] - e, b[5] - e];
    let snapshot = base.clone();
    let context = CollisionContext::of_entity(EntityRef::Stored(id), &snapshot, false);
    let no_physics = !no_collision(world.as_dyn(), &deflated, &context);
    if no_physics {
        let centre = Vec3::new(snapshot.pos.x, f64::midpoint(b[1], b[4]), snapshot.pos.z);
        movement::move_towards_closest_space(world, id, centre);
    }
    // 6. The rest rule, the move and the contact pass, friction.
    let Some((base, _)) = item_ref(world, id) else {
        return;
    };
    let lateral = base.motion.x * base.motion.x + base.motion.z * base.motion.z;
    let rests = base.on_ground
        && lateral <= f64::from(1.0e-5_f32)
        && base.tick_count.wrapping_add(id) % 4 != 0;
    if rests {
        // `applyEffectsFromBlocksForLastMovements`: the contact pass still runs, over the
        // moves the last pass used (slime's step-on, fire, cactus).
        let movements: Vec<(Vec3, Vec3)> =
            item_ref(world, id).map_or_else(Vec::new, |(base, _)| {
                base.physics
                    .final_movements
                    .iter()
                    .map(|m| (m.from, m.to))
                    .collect()
            });
        inside::apply_effects_from_blocks(world, EntityRef::Stored(id), &movements);
        if !alive(world, id) {
            return;
        }
    } else {
        move_and_touch(world, id, no_physics);
        if !alive(world, id) {
            return;
        }
        apply_friction(world, id);
    }
    // 7. Merging.
    let Some((base, item)) = item_ref(world, id) else {
        return;
    };
    let crossed = block_of(base.old_pos) != block_of(base.pos);
    let period = if crossed { 2 } else { 40 };
    if base.tick_count % period == 0 && item.is_mergeable(base) {
        merge_with_neighbours(world, id);
        if !alive(world, id) {
            return;
        }
    }
    // 8. The age.
    if let Some((_, item)) = item_mut(world, id)
        && item.age != INFINITE_LIFETIME
    {
        item.age += 1;
    }
    // 9. The second fluid update and the sync request.
    let heights = update_fluids(world, id);
    let Some((base, item)) = item_mut(world, id) else {
        return;
    };
    if heights.water > 0.0 || heights.lava > 0.0 {
        base.needs_sync = true;
    }
    let d = [
        base.motion.x - old_motion.x,
        base.motion.y - old_motion.y,
        base.motion.z - old_motion.z,
    ];
    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > 0.01 {
        base.needs_sync = true;
    }
    // 10. Despawn.
    if item.age >= LIFETIME {
        discard(world, id);
    }
}

/// `updateInWaterStateAndDoFluidPushing` of the item `id` (CF's fluid pass; tests may stand
/// in for it and count the calls).
fn update_fluids(world: &mut dyn BlockWorld, id: i32) -> FluidHeights {
    #[cfg(test)]
    if let Some(heights) = tests::fluid_override() {
        return heights;
    }
    fluid::update_fluid_state(world, EntityRef::Stored(id))
}

/// `setFluidMovement(multiplier)`: lateral × `multiplier`, a lift of 5e-4 below 0.06 up.
fn float(motion: &mut Vec3, multiplier: f64) {
    motion.x *= multiplier;
    motion.z *= multiplier;
    if motion.y < f64::from(0.06_f32) {
        motion.y += f64::from(5.0e-4_f32);
    }
}

/// `Entity.baseTick` for an item: the first fluid update, burning, the out-of-world discard
/// and the on-fire flag. `None` when the item left the level.
fn base_tick(world: &mut dyn BlockWorld, id: i32) -> Option<FluidHeights> {
    let heights = update_fluids(world, id);
    let in_lava = heights.lava > 0.0;
    let (fire, immune) = {
        let (base, item) = item_ref(world, id)?;
        (base.remaining_fire_ticks, fire_immune(base, item))
    };
    if fire > 0 {
        if immune {
            item_mut(world, id)?.0.remaining_fire_ticks = (fire - 4).max(0);
        } else {
            if fire % 20 == 0 && !in_lava {
                hurt(world, id, &DamageSource::of("minecraft:on_fire"), 1.0);
                if !alive(world, id) {
                    return None;
                }
            }
            item_mut(world, id)?.0.remaining_fire_ticks = fire - 1;
        }
    }
    // `checkBelowWorld`: a non-living entity is discarded (Paper's ceiling included).
    let min_y = f64::from(world.min_y());
    let item_y = item_ref(world, id)?.0.pos.y;
    if item_y < min_y - 64.0
        || world
            .context_ref()
            .environment
            .at_nether_ceiling_void(item_y)
    {
        discard(world, id);
        return None;
    }
    let (base, _) = item_mut(world, id)?;
    let on_fire = base.remaining_fire_ticks > 0;
    set_shared_flag(base, 0, on_fire);
    Some(heights)
}

/// `setSharedFlag(bit, value)`: the shared flags byte, set only when it changes.
fn set_shared_flag(base: &mut EntityBase, bit: u8, value: bool) {
    let current = match base.data.get(DATA_SHARED_FLAGS) {
        Some(DataValue::Byte(flags)) => *flags,
        _ => 0,
    };
    let flags = if value {
        current | (1 << bit)
    } else {
        current & !(1 << bit)
    };
    if flags != current {
        base.data.set(DATA_SHARED_FLAGS, DataValue::Byte(flags));
    }
}

/// The move of the tick with the entity's [`movement::MoveState`], then the block contact pass
/// over the tick's movements.
fn move_and_touch(world: &mut dyn BlockWorld, id: i32, no_physics: bool) {
    let Some((base, _)) = item_mut(world, id) else {
        return;
    };
    let facts = MoveFacts {
        no_physics,
        ..MoveFacts::for_kind(MotionKind::Item, base.no_gravity)
    };
    let motion = base.motion;
    let mut state = std::mem::take(&mut base.physics);
    movement::move_with(world, id, &mut state, &facts, MoverType::SelfMove, motion);
    let Some((base, _)) = item_mut(world, id) else {
        return;
    };
    base.physics = state;
    let (old_pos, pos) = (base.old_pos, base.pos);
    let movements: Vec<(Vec3, Vec3)> = base
        .physics
        .take_movements(old_pos, pos)
        .into_iter()
        .map(|m| (m.from, m.to))
        .collect();
    inside::apply_effects_from_blocks(world, EntityRef::Stored(id), &movements);
}

/// Friction after the move and the ground bounce.
fn apply_friction(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, _)) = item_ref(world, id) else {
        return;
    };
    let facts = MoveFacts::for_kind(MotionKind::Item, base.no_gravity);
    let ground = f64::from(movement::ground_friction(
        world.as_dyn(),
        base,
        &base.physics,
        &facts,
    ));
    let drag = f64::from(facts.air_drag);
    let Some((base, _)) = item_mut(world, id) else {
        return;
    };
    base.motion = Vec3::new(
        base.motion.x * ground,
        base.motion.y * drag,
        base.motion.z * ground,
    );
    if base.on_ground && base.motion.y < 0.0 {
        base.motion.y *= -0.5;
    }
}

/// Paper's `ItemEntity.inactiveTick` of the item `id`: the pickup delay and the age count, the
/// item despawns at its lifetime; nothing moves.
pub fn inactive_tick(world: &mut dyn BlockWorld, id: i32) {
    let Some((_, item)) = item_mut(world, id) else {
        return;
    };
    if item.pickup_delay > 0 && item.pickup_delay != INFINITE_PICKUP_DELAY {
        item.pickup_delay -= 1;
    }
    if item.age != INFINITE_LIFETIME {
        item.age += 1;
    }
    if item.age >= LIFETIME {
        discard(world, id);
    }
}

// =============================================================================================
// Merging
// =============================================================================================

/// `mergeWithNeighbours`: the mergeable items in the box inflated by (0.5, 0, 0.5), in query
/// order, until this one is absorbed.
fn merge_with_neighbours(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, _)) = item_ref(world, id) else {
        return;
    };
    let b = base.bounding_box();
    let area = [
        b[0] - MERGE_RADIUS,
        b[1],
        b[2] - MERGE_RADIUS,
        b[3] + MERGE_RADIUS,
        b[4],
        b[5] + MERGE_RADIUS,
    ];
    let partners = world.context_ref().entities.entities_in(&area, |entity| {
        entity.id() != id
            && matches!(&entity.kind, EntityKind::Item(item) if item.is_mergeable(&entity.base))
    });
    for other in partners {
        let mergeable = item_ref(world, other).is_some_and(|(b, i)| i.is_mergeable(b));
        if mergeable {
            try_to_merge(world, id, other);
        }
        if !alive(world, id) {
            break;
        }
    }
}

/// `tryToMerge(other)`: same owner, the stacks fit together and have the same item and
/// components; the smaller is absorbed into the larger, a tie absorbs this item (S3).
fn try_to_merge(world: &mut dyn BlockWorld, id: i32, other: i32) {
    let (Some((_, this)), Some((_, that))) = (item_ref(world, id), item_ref(world, other)) else {
        return;
    };
    if this.owner != that.owner || !are_mergeable(this.stack(), that.stack()) {
        return;
    }
    if that.stack().count() < this.stack().count() {
        merge(world, id, other);
    } else {
        merge(world, other, id);
    }
}

/// `ItemEntity.areMergable(destination, origin)`.
pub fn are_mergeable(destination: &ItemStack, origin: &ItemStack) -> bool {
    origin.count() + destination.count() <= origin.max_stack_size()
        && ItemStack::is_same_item_same_components(destination, origin)
}

/// `merge(destination, origin)`: the origin's items move into the destination's stack (a new
/// stack: dirty), the destination keeps the larger pickup delay and the smaller age, and an
/// emptied origin is discarded at once.
fn merge(world: &mut dyn BlockWorld, destination: i32, origin: i32) {
    let Some((_, origin_item)) = item_ref(world, origin) else {
        return;
    };
    let (origin_delay, origin_age) = (origin_item.pickup_delay, origin_item.age);
    let mut origin_stack = origin_item.stack().clone();
    let Some((_, item)) = item_mut(world, destination) else {
        return;
    };
    let destination_stack = item.stack().clone();
    let moved = (destination_stack.max_stack_size().min(64) - destination_stack.count())
        .min(origin_stack.count());
    let merged = destination_stack.copy_with_count(destination_stack.count() + moved);
    origin_stack.shrink(moved);
    item.set_stack(merged);
    item.pickup_delay = item.pickup_delay.max(origin_delay);
    item.age = item.age.min(origin_age);
    let emptied = origin_stack.is_empty();
    if let Some((_, item)) = item_mut(world, origin) {
        // Shrunk in place in vanilla.
        *item.stack_mut() = origin_stack;
    }
    if emptied {
        discard(world, origin);
    }
}

// =============================================================================================
// Damage
// =============================================================================================

/// Whether the damage type `kind` is in the `minecraft:damage_type` tag `tag`.
fn damage_in_tag(kind: &str, tag: &str) -> bool {
    let Some(id) = plank_items::registry::id_of("minecraft:damage_type", kind) else {
        return false;
    };
    plank_data::tags::registry_tag("minecraft:damage_type", tag).is_some_and(|t| t.contains(id))
}

/// `ItemStack.canBeHurtBy(source)`: unless the stack's `damage_resistant` types hold the
/// source's type.
pub fn can_be_hurt_by(stack: &ItemStack, kind: &str) -> bool {
    let Some(ComponentValue::DamageResistant(resistant)) =
        stack.get(ComponentType::DAMAGE_RESISTANT)
    else {
        return true;
    };
    let id = plank_items::registry::id_of("minecraft:damage_type", kind);
    let resists = match &resistant.types {
        plank_items::registry::HolderSet::Tag(tag) => {
            let tag = tag.to_string();
            id.is_some_and(|id| {
                plank_data::tags::registry_tag("minecraft:damage_type", &tag)
                    .is_some_and(|t| t.contains(id))
            })
        }
        direct @ plank_items::registry::HolderSet::Direct(_) => {
            id.is_some_and(|id| direct.contains_direct(id))
        }
    };
    !resists
}

/// `ItemEntity.fireImmune`: the stack resists `in_fire`, or the type is fire immune.
pub(crate) fn fire_immune(base: &EntityBase, item: &ItemEntity) -> bool {
    !can_be_hurt_by(item.stack(), "minecraft:in_fire")
        || super::types::info(base.type_id).is_some_and(|info| info.fire_immune)
}

/// `ItemEntity.hurtServer(level, source, amount)` of the item `id`: refused when removed,
/// invulnerable for good or for a time (unless the source bypasses it or a creative player
/// causes it), a fire source on a fire-immune item, or a
/// type the stack's `damage_resistant` holds; otherwise `hurtMarked` (the motion goes to the
/// viewers), the health drops by `amount` (truncated) and at 0 the stack's `onDestroyed`
/// (shulker boxes and bundles spill their contents) and the discard. Returns whether the hurt
/// went through.
pub fn hurt(world: &mut dyn BlockWorld, id: i32, source: &DamageSource, amount: f32) -> bool {
    let Some((base, item)) = item_ref(world, id) else {
        return false;
    };
    let invulnerable = (base.invulnerable || base.invulnerable_time > 0)
        && !damage_in_tag(&source.kind, "minecraft:bypasses_invulnerability")
        && !crate::entity::static_entity::is_creative_player(world.as_dyn(), source.causing);
    if !base.is_alive()
        || invulnerable
        || damage_in_tag(&source.kind, "minecraft:is_fire") && fire_immune(base, item)
        || !can_be_hurt_by(item.stack(), &source.kind)
    {
        return false;
    }
    let pos = base.pos;
    let Some((base, item)) = item_mut(world, id) else {
        return false;
    };
    base.sync_velocity = true;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (int) cast, saved as a short"
    )]
    let health = (f32::from(item.health) - amount) as i32;
    item.health = i16::try_from(health).unwrap_or(i16::MIN);
    // `hurtServer`: `entity_damage` at the item with the causing entity, before the
    // stack's destruction at 0 health.
    let context = match source.causing {
        Some(causing) => crate::world::game_event::GameEventContext::of(causing),
        None => crate::world::game_event::GameEventContext::default(),
    };
    world.post_game_event(
        crate::world::game_event::GameEvent::ENTITY_DAMAGE,
        pos,
        &context,
    );
    if health <= 0 {
        on_destroyed(world, id);
        discard(world, id);
    }
    true
}

/// `Item.onDestroyed(itemEntity)`: a block item with `container` contents (shulker boxes) and a
/// bundle spill their stacks as new items at the item's position.
fn on_destroyed(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, item)) = item_mut(world, id) else {
        return;
    };
    let pos = base.pos;
    let mut spilled: Vec<ItemStack> = Vec::new();
    let stack = item.stack_mut();
    if let Some(ComponentValue::Container(contents)) = stack.get(ComponentType::CONTAINER) {
        spilled.extend(contents.non_empty().map(ItemStackTemplate::create));
        stack.remove(ComponentType::CONTAINER);
    }
    if let Some(ComponentValue::BundleContents(contents)) =
        stack.get(ComponentType::BUNDLE_CONTENTS)
    {
        spilled.extend(contents.items().iter().map(ItemStackTemplate::create));
        stack.remove(ComponentType::BUNDLE_CONTENTS);
    }
    for piece in spilled {
        let motion = default_motion(&mut world.context().entity_random);
        let spec = SpawnSpec {
            pos: [pos.x, pos.y, pos.z],
            motion,
            pickup_delay: 0,
            thrower: None,
        };
        spawn(world, piece, &spec);
    }
}

/// `Entity.lavaHurt` of the item `id` (the lava contact effect, CF): unless fire immune, set
/// on fire for 15 seconds, hurt by `lava` for 4, and on a successful hurt that killed it or on
/// every tenth tick count, `entity.generic.burn` (ambient, volume 0.4, pitch 2 + 0..0.4) at the
/// item (S5: one sound, on the killing tick).
pub fn lava_hurt(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, item)) = item_mut(world, id) else {
        return;
    };
    if fire_immune(base, item) {
        return;
    }
    if base.remaining_fire_ticks < LAVA_FIRE_TICKS {
        base.remaining_fire_ticks = LAVA_FIRE_TICKS;
    }
    let (pos, tick_count, silent) = (base.pos, base.tick_count, base.silent);
    if !hurt(world, id, &DamageSource::of("minecraft:lava"), 4.0) {
        return;
    }
    let dead = item_ref(world, id).is_none_or(|(_, item)| item.health <= 0);
    if !(dead || tick_count % 10 == 0) || silent {
        return;
    }
    let pitch = 2.0 + world.context().entity_random.next_float() * 0.4;
    if let Some(sound) = crate::blocks::sign::sound_id("minecraft:entity.generic.burn") {
        world
            .context()
            .events
            .entities
            .push(super::events::EntityEvent::Sound {
                sound,
                source: SoundSource::Ambient,
                pos,
                volume: 0.4,
                pitch,
                except: None,
            });
    }
}

// =============================================================================================
// Pickup
// =============================================================================================

/// The stack of the item record `entity` when `collector` may pick it up now: alive, the
/// delay over, not empty, and no other owner (the gate of `ItemEntity.playerTouch`, where Paper
/// asks its pickup events; ADR 0022's `player.pickup_item`).
pub fn pickup_ready(entity: &Entity, collector: u128) -> Option<&ItemStack> {
    let EntityKind::Item(item) = &entity.kind else {
        return None;
    };
    if !entity.base.is_alive() || item.pickup_delay != 0 || item.stack.is_empty() {
        return None;
    }
    if item.owner.is_some_and(|owner| owner != collector) {
        return None;
    }
    Some(&item.stack)
}

/// `ItemEntity.playerTouch` (Paper with no plugins) on the record `entity`: when the delay is
/// over and the owner rule allows `collector`, offers the stack to `target`. Returns the count
/// to report in `take_item_entity` (the count **before** the pickup, like vanilla) when the
/// source reports the pickup; the stack is then empty (the caller removes the item) when
/// everything was. The offered stack is the live one, as in vanilla: whatever `target` kept
/// stays on the ground even when it reports no progress in its last round (a partial
/// insertion returns false). The stack shrinks in place: its synched value is not marked
/// dirty.
pub fn try_pickup(
    entity: &mut Entity,
    collector: u128,
    target: &mut dyn PickupTarget,
) -> Option<i32> {
    pickup_ready(entity, collector)?;
    let EntityKind::Item(item) = &mut entity.kind else {
        return None;
    };
    let original = item.stack.count();
    let mut stack = item.stack.clone();
    let added = target.add_item(&mut stack);
    item.stack = stack;
    if !added {
        return None;
    }
    Some(original)
}

#[cfg(test)]
mod tests;
