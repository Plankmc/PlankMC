//! Experience orbs (M10 design D15, D16; spike S6): the award ladder (Paper's), the spawn-time
//! merge into an orb with id ≡ r (mod 40), the tick and the part of the player's pickup that is
//! a rule (Mending's repair). The pickup itself (one orb per tick, `take_xp_delay`, the packets)
//! runs in the application's player living tick.
//!
//! # Awards (`ExperienceOrb.award`)
//!
//! An amount is split by [`experience_value`]: Paper's 16 steps from 162670129 down to 4957,
//! then vanilla's 2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3, 1 (S6: 2 → 1 + 1, 6 → 3 + 3,
//! 7 → 7). Each piece first tries to merge into an orb in the 1-block box around the position
//! whose id − r is a multiple of 40 for one `nextInt(40)` of the level random and which has the
//! same value (the first in query order: its count + 1, its age 0); otherwise a new orb is added
//! there: a UUID, a yaw and the motion (X and Z in ±0.2, Y in [0, 0.4)) from the entity random,
//! moved to the nearest free spot of a cube of its size around its centre when it collides.
//!
//! [`award`] is `addFreshEntity`: the application pairs each new orb at once (the entity
//! outbox's `Spawned`). [`award_after_drops`] queues the award in the world outbox
//! (`WorldEvent::AwardExperience`) behind the item drops of a broken block; the application
//! spawns those items, then awards the experience with [`award_unpaired`] and pairs the new
//! orbs, so their ids and spawn bundles follow the items' (Paper's order, S6), whichever phase
//! broke the block.
//!
//! # The tick (`ExperienceOrb.tick`)
//!
//! 1. `baseTick`: the fluid update, burning (an `on_fire` hurt of 1 every 20 fire ticks
//!    unless in lava), the discard 64 blocks below the level, the on-fire flag.
//! 2. Eyes in water: the underwater motion (lateral × 0.99, Y + 5e-4 up to 0.06); else, when
//!    the box is free, gravity 0.03.
//! 3. In a lava block: a random pop (X, Z ±0.2, Y 0.2; four floats of the entity random).
//! 4. At `tick_count % 20 == 1`: the merge scan over the box inflated by 0.5: orbs with the
//!    same value whose id is congruent mod 40 are absorbed (count summed, age the smaller).
//! 5. Following: a spectator, or a player farther than 8 blocks, is dropped for the nearest
//!    alive non-spectator player within 8 blocks; the pull is the direction to the player's
//!    mid-eye height × (1 − d/8)² × 0.1.
//! 6. With no player followed, a colliding box whose next position also collides is pushed
//!    towards the closest free side (`needsSync`).
//! 7. `Entity.move`, the block contact pass, friction (block friction × 0.98 on the ground,
//!    0.98 otherwise; × 0.98 vertically), and a landing faster than gravity bounces with
//!    −0.4 × the fall speed.
//! 8. The age counts; at [`LIFETIME`] the orb is discarded.
//!
//! An inactive orb (Paper's activation range) does nothing (`crate::entity::tick_entities`).
//!
//! # Known differences (design §5)
//!
//! * Every draw comes from the level's entity random (`WorldContext::entity_random`), not a
//!   random per entity or per player.
//! * A loaded or summoned orb has no synched value in its record: the application's tracker
//!   view adds index 8 from the orb, but the value is not resent with the first update as
//!   Paper does after `readAdditionalSaveData` ([`sync_value`] is the hook for the decoders).

use std::sync::OnceLock;

use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::data::DataValue;
use super::physics::collide::{find_free_position, no_collision};
use super::physics::fluid::{self, FluidHeights};
use super::physics::inside;
use super::physics::movement::{self, MotionKind, MoveFacts, MoverType};
use super::physics::shapes::CollisionContext;
use super::{Entity, EntityBase, EntityKind, EntityRef, RemovalReason, add_fresh_entity};
use crate::enchant::{EQUIPMENT_ORDER, item_enchantments, repair_with_xp};
use crate::inventory::durability::is_damageable;
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::events::WorldEvent;
use crate::world::{BlockWorld, PlayerFacts};

/// `ExperienceOrb.LIFETIME`.
pub const LIFETIME: i32 = 6000;
/// `ExperienceOrb.ORB_GROUPS_PER_AREA` (Paper's `xp-orb-groups-per-area` default).
pub const ORB_GROUPS_PER_AREA: i32 = 40;
/// `ExperienceOrb.DEFAULT_HEALTH`.
pub const DEFAULT_HEALTH: i16 = 5;
/// `getDefaultGravity`.
pub const GRAVITY: f64 = 0.03;
/// Synched data index of the value (`DATA_VALUE`, after the eight `Entity` values).
pub const DATA_VALUE: u8 = 8;
/// Width and height of an orb's box (`sized(0.5F, 0.5F)`).
pub const SIZE: f64 = 0.5;
/// How far an orb looks for a player to follow.
pub const FOLLOW_RANGE: f64 = 8.0;
/// Synched data index of the shared flags (bit 0 on fire).
const DATA_SHARED_FLAGS: u8 = 0;
/// Mending's effect component.
const REPAIR_WITH_XP: &str = "repair_with_xp";

/// The fields of a `minecraft:experience_orb` (keys `Value` as an int, Paper; `Count`,
/// `Health`, `Age`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperienceOrb {
    /// `value`.
    pub value: i32,
    /// `count`: orbs merged into this one.
    pub count: i32,
    /// `age`.
    pub age: i32,
    /// `health`.
    pub health: i16,
    /// The player followed (entity id), checked every tick.
    pub following: Option<i32>,
}

impl ExperienceOrb {
    /// A fresh orb worth `value`.
    pub const fn new(value: i32) -> Self {
        Self {
            value,
            count: 1,
            age: 0,
            health: DEFAULT_HEALTH,
            following: None,
        }
    }
}

// =============================================================================================
// Awards
// =============================================================================================

/// `ExperienceOrb.getExperienceValue` with Paper's larger steps: the largest piece an award
/// of `amount` spawns first.
pub const fn experience_value(amount: i32) -> i32 {
    const PAPER: [i32; 15] = [
        81_335_063, 40_667_527, 20_333_759, 10_166_857, 5_083_423, 2_541_701, 1_270_849, 635_413,
        317_701, 158_849, 79_423, 39_709, 19_853, 9923, 4957,
    ];
    const VANILLA: [i32; 10] = [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3];
    if amount > 162_670_129 {
        return amount - 100_000;
    }
    let mut i = 0;
    while i < PAPER.len() {
        if amount > PAPER[i] {
            return PAPER[i];
        }
        i += 1;
    }
    let mut i = 0;
    while i < VANILLA.len() {
        if amount >= VANILLA[i] {
            return VANILLA[i];
        }
        i += 1;
    }
    1
}

/// The pieces an award of `amount` is split into, in spawn order.
pub fn split(mut amount: i32) -> Vec<i32> {
    let mut pieces = Vec::new();
    while amount > 0 {
        let piece = experience_value(amount);
        amount -= piece;
        pieces.push(piece);
    }
    pieces
}

/// `ExperienceOrb.award(level, pos, amount)`: splits `amount` by Paper's ladder and merges each
/// piece into an orb nearby or spawns a new one at `pos`; new orbs are paired at once (see the
/// module documentation).
pub fn award(world: &mut dyn BlockWorld, pos: Vec3, amount: i32) {
    award_with(world, pos, Vec3::ZERO, amount, true);
}

/// `ExperienceOrb.awardWithDirection(level, pos, direction, amount)` (M10b B23: an experience
/// bottle's orbs): [`award`] whose new orbs start a quarter block (half their size) along the
/// unit `direction` from `pos` and whose random motion is turned to point along it (a motion
/// against `direction` is reversed). A zero `direction` is [`award`].
pub fn award_with_direction(world: &mut dyn BlockWorld, pos: Vec3, direction: Vec3, amount: i32) {
    award_with(world, pos, direction, amount, true);
}

/// [`award`] after the item spawns of the world outbox (block experience, a broken furnace;
/// see the module documentation): a positive amount is queued as
/// [`WorldEvent::AwardExperience`] behind them; the application awards it with
/// [`award_unpaired`] when it drains the event.
pub fn award_after_drops(world: &mut dyn BlockWorld, pos: Vec3, amount: i32) {
    if amount > 0 {
        world
            .context()
            .events
            .push(WorldEvent::AwardExperience { pos, amount });
    }
}

/// [`award`] whose new orbs are added to the store without the entity outbox's `Spawned`:
/// the caller pairs them. Returns the new orbs' ids, in spawn order (a piece merged into an
/// existing orb adds none).
pub fn award_unpaired(world: &mut dyn BlockWorld, pos: Vec3, amount: i32) -> Vec<i32> {
    award_with(world, pos, Vec3::ZERO, amount, false)
}

/// `level.addFreshEntity(new ExperienceOrb(level, pos, Vec3.ZERO, value))`: one orb with the
/// whole `value` (a villager's trade reward), not the award ladder. `None` for a
/// non-positive value or in an unloaded chunk.
pub fn add_one(world: &mut dyn BlockWorld, pos: Vec3, value: i32) -> Option<i32> {
    if value <= 0 {
        return None;
    }
    spawn(world, pos, Vec3::ZERO, value, true)
}

fn award_with(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    direction: Vec3,
    amount: i32,
    pair_now: bool,
) -> Vec<i32> {
    // Lazy, one piece at a time: a piece can join the orb an earlier one has just spawned.
    split(amount)
        .into_iter()
        .filter_map(|value| {
            if try_merge_to_existing(world, pos, value) {
                return None;
            }
            spawn(world, pos, direction, value, pair_now)
        })
        .collect()
}

/// `tryMergeToExisting`: one `nextInt(40)` of the level random, then the first orb in the
/// 1-block box around `pos` (query order) with the same value whose id is congruent to it.
fn try_merge_to_existing(world: &mut dyn BlockWorld, pos: Vec3, value: i32) -> bool {
    let area = [
        pos.x - 0.5,
        pos.y - 0.5,
        pos.z - 0.5,
        pos.x + 0.5,
        pos.y + 0.5,
        pos.z + 0.5,
    ];
    let group = world.context().random.next_int_bounded(ORB_GROUPS_PER_AREA);
    let found = world.context_ref().entities.entities_in(&area, |entity| {
        entity.base.is_alive()
            && matches!(&entity.kind, EntityKind::ExperienceOrb(orb)
                if can_merge(entity.id(), orb.value, group, value))
    });
    let Some(&first) = found.first() else {
        return false;
    };
    if let Some((_, orb)) = orb_mut(world, first) {
        orb.count += 1;
        orb.age = 0;
    }
    true
}

/// `canMerge(orb, id, value)`: the orb's id is congruent to `id` mod 40 and it has `value`.
const fn can_merge(orb_id: i32, orb_value: i32, id: i32, value: i32) -> bool {
    orb_id.wrapping_sub(id) % ORB_GROUPS_PER_AREA == 0 && orb_value == value
}

/// The `minecraft:entity_type` id of `minecraft:experience_orb`.
pub fn orb_type_id() -> i32 {
    static ID: OnceLock<i32> = OnceLock::new();
    *ID.get_or_init(|| super::types::type_id("minecraft:experience_orb").unwrap_or(-1))
}

/// A new orb record worth `value` at `pos` with `motion` and `yaw`; its synched value is set
/// (dirty), so the tracker sends it again with its first update (S6).
pub fn new_entity(id: i32, uuid: u128, pos: Vec3, value: i32, motion: Vec3, yaw: f32) -> Entity {
    #[allow(clippy::cast_possible_truncation, reason = "the box size is a float")]
    let size = SIZE as f32;
    let mut base = EntityBase::new(id, uuid, orb_type_id(), pos, size, size);
    base.motion = motion;
    base.yaw = yaw;
    base.old_yaw = yaw;
    sync_value(&mut base, value);
    Entity {
        base,
        kind: EntityKind::ExperienceOrb(ExperienceOrb::new(value)),
    }
}

/// `setValue`: the synched value (index 8), dirty when it changed.
pub fn sync_value(base: &mut EntityBase, value: i32) {
    base.data.set(DATA_VALUE, DataValue::Int(value));
}

/// `new ExperienceOrb(level, pos, direction, value)` and `addFreshEntity` (paired at once when
/// `pair_now`): the random motion turned along a non-zero `direction` (reversed when their dot
/// product is negative), the orb moved half its size along the unit `direction`. `None` in an
/// unloaded chunk.
fn spawn(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    direction: Vec3,
    value: i32,
    pair_now: bool,
) -> Option<i32> {
    if !world.is_loaded(block_of(pos)) {
        return None;
    }
    let context = world.context();
    let id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = insecure_uuid(random);
    let yaw = random.next_float() * 360.0;
    let x = (random.next_double() * 0.2 - 0.1) * 2.0;
    let y = random.next_double() * 0.2 * 2.0;
    let z = (random.next_double() * 0.2 - 0.1) * 2.0;
    let mut motion = Vec3::new(x, y, z);
    let length_sqr =
        direction.x * direction.x + direction.y * direction.y + direction.z * direction.z;
    let dot = direction.x * x + direction.y * y + direction.z * z;
    if length_sqr > 0.0 && dot < 0.0 {
        motion = Vec3::new(-x, -y, -z);
    }
    // `AABB.getSize`: the mean of the box's three sides.
    let offset = SIZE * 0.5;
    let unit = crate::entity::projectile::motion::normalize(direction);
    let pos = Vec3::new(
        pos.x + unit.x * offset,
        pos.y + unit.y * offset,
        pos.z + unit.z * offset,
    );
    let mut entity = new_entity(id, uuid, pos, value, motion, yaw);
    unstuck_if_possible(world.as_dyn(), &mut entity);
    if pair_now {
        Some(add_fresh_entity(world, entity))
    } else {
        Some(world.context().entities.add(entity))
    }
}

/// `unstuckIfPossible(size)`: a box that collides moves to the free position nearest its
/// centre within a cube of the box's size around it.
fn unstuck_if_possible(world: &dyn BlockWorld, entity: &mut Entity) {
    let base = &entity.base;
    let context = CollisionContext::of_entity(EntityRef::Stored(base.id), base, false);
    if no_collision(world, &base.bounding_box(), &context) {
        return;
    }
    let (width, height) = (f64::from(base.width), f64::from(base.height));
    let size = (width + height + width) / 3.0;
    let centre = Vec3::new(base.pos.x, base.pos.y + height / 2.0, base.pos.z);
    let half = size / 2.0;
    let allowed = [
        centre.x - half,
        centre.y - half,
        centre.z - half,
        centre.x + half,
        centre.y + half,
        centre.z + half,
    ];
    if let Some(free) =
        find_free_position(world, &context, &allowed, centre, [width, height, width])
    {
        let pos = Vec3::new(free.x, free.y - height / 2.0, free.z);
        entity.base.pos = pos;
        entity.base.old_pos = pos;
    }
}

// =============================================================================================
// Record access
// =============================================================================================

fn orb_mut(world: &mut dyn BlockWorld, id: i32) -> Option<(&mut EntityBase, &mut ExperienceOrb)> {
    match world.context().entities.get_mut(id)? {
        Entity {
            base,
            kind: EntityKind::ExperienceOrb(orb),
        } => Some((base, orb)),
        _ => None,
    }
}

fn orb_ref(world: &dyn BlockWorld, id: i32) -> Option<(&EntityBase, &ExperienceOrb)> {
    match world.context_ref().entities.get(id)? {
        Entity {
            base,
            kind: EntityKind::ExperienceOrb(orb),
        } => Some((base, orb)),
        _ => None,
    }
}

fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    orb_ref(world, id).is_some_and(|(base, _)| base.is_alive())
}

fn discard(world: &mut dyn BlockWorld, id: i32) {
    super::remove_entity(world, id, RemovalReason::Discarded);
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
// The tick
// =============================================================================================

/// One `ExperienceOrb.tick` of the orb `id` (after the level's `commonTick` part); see the
/// module documentation.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    // 1. `baseTick`.
    if base_tick(world, id).is_none() {
        return;
    }
    let Some((base, _)) = orb_ref(world, id) else {
        return;
    };
    let snapshot = base.clone();
    let context = CollisionContext::of_entity(EntityRef::Stored(id), &snapshot, false);
    let colliding = !no_collision(world.as_dyn(), &snapshot.bounding_box(), &context);
    // 2. Underwater motion or gravity.
    let eyes_in_water = fluid::eyes_in_water(world.as_dyn(), EntityRef::Stored(id));
    let gravity = if snapshot.no_gravity { 0.0 } else { GRAVITY };
    let in_lava = crate::fluids::state::fluid_state(world.state(snapshot.block_pos())).is_lava();
    let Some((base, _)) = orb_mut(world, id) else {
        return;
    };
    if eyes_in_water {
        let m = base.motion;
        base.motion = Vec3::new(
            m.x * f64::from(0.99_f32),
            (m.y + f64::from(5.0e-4_f32)).min(f64::from(0.06_f32)),
            m.z * f64::from(0.99_f32),
        );
    } else if !colliding {
        base.motion.y -= gravity;
    }
    // 3. The lava pop.
    if in_lava {
        let (x, z, synced) = lava_pop(world, snapshot.uuid);
        if let Some((base, _)) = orb_mut(world, id) {
            base.motion = Vec3::new(f64::from(x), f64::from(0.2_f32), f64::from(z));
            if synced {
                base.needs_sync = true;
            }
        }
    }
    // 4. The merge scan.
    if snapshot.tick_count % 20 == 1 {
        scan_for_merges(world, id);
    }
    // 5. Following.
    follow_nearby_player(world, id);
    // 6. The push out of blocks.
    let Some((base, orb)) = orb_ref(world, id) else {
        return;
    };
    if orb.following.is_none() && colliding {
        let b = base.bounding_box();
        let m = base.motion;
        let next = [
            b[0] + m.x,
            b[1] + m.y,
            b[2] + m.z,
            b[3] + m.x,
            b[4] + m.y,
            b[5] + m.z,
        ];
        if !no_collision(world.as_dyn(), &next, &context) {
            let centre = Vec3::new(base.pos.x, f64::midpoint(b[1], b[4]), base.pos.z);
            movement::move_towards_closest_space(world, id, centre);
            if let Some((base, _)) = orb_mut(world, id) {
                base.needs_sync = true;
            }
        }
    }
    // 7. The move, the contact pass, friction and the bounce.
    let Some((base, _)) = orb_ref(world, id) else {
        return;
    };
    let fall_speed = base.motion.y;
    move_and_touch(world, id);
    if !alive(world, id) {
        return;
    }
    apply_friction(world, id, fall_speed);
    // 8. The age.
    let Some((_, orb)) = orb_mut(world, id) else {
        return;
    };
    orb.age += 1;
    if orb.age >= LIFETIME {
        discard(world, id);
    }
}

/// The lava pop's horizontal motion, and whether the orb must sync it: 26.4 draws from a
/// random seeded with the orb's UUID and the game time (`setSynchronizedRandomSeed`, so the
/// client predicts it); 26.3 draws four floats from the entity random `E`.
fn lava_pop(world: &mut dyn BlockWorld, uuid: u128) -> (f32, f32, bool) {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_possible_wrap,
            reason = "the low 64 bits of the UUID, as Java's long"
        )]
        let seed = uuid as u64 as i64 ^ world.game_time();
        let mut random = JavaRandom::new(seed);
        let x = (random.next_float() - random.next_float()) * 0.2;
        let z = (random.next_float() - random.next_float()) * 0.2;
        return (x, z, true);
    }
    let random = &mut world.context().entity_random;
    let x = (random.next_float() - random.next_float()) * 0.2;
    let z = (random.next_float() - random.next_float()) * 0.2;
    (x, z, false)
}

/// `Entity.baseTick` for an orb: the fluid update, burning, the out-of-world discard and the
/// on-fire flag. `None` when the orb left the level.
fn base_tick(world: &mut dyn BlockWorld, id: i32) -> Option<FluidHeights> {
    let heights = fluid::update_fluid_state(world, EntityRef::Stored(id));
    let in_lava = heights.lava > 0.0;
    let fire = orb_ref(world, id)?.0.remaining_fire_ticks;
    if fire > 0 {
        if fire % 20 == 0 && !in_lava {
            inside::hurt_stored(world, id, &DamageSource::of("minecraft:on_fire"), 1.0);
            if !alive(world, id) {
                return None;
            }
        }
        orb_mut(world, id)?.0.remaining_fire_ticks = fire - 1;
    }
    let min_y = f64::from(world.min_y());
    let orb_y = orb_ref(world, id)?.0.pos.y;
    if orb_y < min_y - 64.0
        || world
            .context_ref()
            .environment
            .at_nether_ceiling_void(orb_y)
    {
        discard(world, id);
        return None;
    }
    let (base, _) = orb_mut(world, id)?;
    let on_fire = base.remaining_fire_ticks > 0;
    let current = match base.data.get(DATA_SHARED_FLAGS) {
        Some(DataValue::Byte(flags)) => *flags,
        _ => 0,
    };
    let flags = if on_fire { current | 1 } else { current & !1 };
    if flags != current {
        base.data.set(DATA_SHARED_FLAGS, DataValue::Byte(flags));
    }
    Some(heights)
}

/// `scanForMerges`: the orbs in the box inflated by 0.5 with this orb's value and an id
/// congruent mod 40, absorbed in query order.
fn scan_for_merges(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, orb)) = orb_ref(world, id) else {
        return;
    };
    let b = base.bounding_box();
    let area = [
        b[0] - 0.5,
        b[1] - 0.5,
        b[2] - 0.5,
        b[3] + 0.5,
        b[4] + 0.5,
        b[5] + 0.5,
    ];
    let value = orb.value;
    let partners = world.context_ref().entities.entities_in(&area, |entity| {
        entity.id() != id
            && entity.base.is_alive()
            && matches!(&entity.kind, EntityKind::ExperienceOrb(other)
                if can_merge(entity.id(), other.value, id, value))
    });
    for other in partners {
        let Some((base, absorbed)) = orb_ref(world, other) else {
            continue;
        };
        if !base.is_alive() {
            continue;
        }
        let (count, age) = (absorbed.count, absorbed.age);
        if let Some((_, orb)) = orb_mut(world, id) {
            orb.count += count;
            orb.age = orb.age.min(age);
        }
        discard(world, other);
    }
}

/// `Level.getNearestPlayer(entity, range)` with `NO_SPECTATORS`: the closest player strictly
/// within `range` of `pos`, the first one on ties.
fn nearest_player(players: &[PlayerFacts], pos: Vec3, range: f64) -> Option<&PlayerFacts> {
    let mut best: Option<(&PlayerFacts, f64)> = None;
    for player in players.iter().filter(|p| !p.spectator) {
        let d = distance_sqr(player.feet, pos);
        if d < range * range && best.is_none_or(|(_, nearest)| d < nearest) {
            best = Some((player, d));
        }
    }
    best.map(|(player, _)| player)
}

fn distance_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

/// `followNearbyPlayer`: see the module documentation.
fn follow_nearby_player(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, orb)) = orb_ref(world, id) else {
        return;
    };
    let pos = base.pos;
    let players = world.players();
    let kept = orb
        .following
        .and_then(|followed| players.iter().find(|p| p.entity_id == followed))
        .filter(|p| !p.spectator && distance_sqr(p.feet, pos) <= FOLLOW_RANGE * FOLLOW_RANGE);
    let target = match kept {
        Some(player) => Some(*player),
        None => nearest_player(players, pos, FOLLOW_RANGE)
            .filter(|p| !p.spectator && p.alive)
            .copied(),
    };
    let Some((base, orb)) = orb_mut(world, id) else {
        return;
    };
    orb.following = target.as_ref().map(|p| p.entity_id);
    let Some(player) = target else {
        return;
    };
    // `getEyeHeight()` is a float (1.62f standing), widened before the halving.
    #[allow(clippy::cast_possible_truncation, reason = "the eye height is a float")]
    let eye_height = f64::from((player.eyes.y - player.feet.y) as f32);
    let delta = Vec3::new(
        player.feet.x - base.pos.x,
        player.feet.y + eye_height / 2.0 - base.pos.y,
        player.feet.z - base.pos.z,
    );
    let length = (delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt();
    if length < f64::from(1.0e-5_f32) {
        return;
    }
    let power = 1.0 - length / FOLLOW_RANGE;
    let scale = power * power * 0.1;
    base.motion = Vec3::new(
        base.motion.x + delta.x / length * scale,
        base.motion.y + delta.y / length * scale,
        base.motion.z + delta.z / length * scale,
    );
}

/// The move with the orb's [`movement::MoveState`], then the block contact pass.
fn move_and_touch(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, _)) = orb_mut(world, id) else {
        return;
    };
    let facts = MoveFacts::for_kind(MotionKind::ExperienceOrb, base.no_gravity);
    let motion = base.motion;
    let mut state = std::mem::take(&mut base.physics);
    movement::move_with(world, id, &mut state, &facts, MoverType::SelfMove, motion);
    let Some((base, _)) = orb_mut(world, id) else {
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

/// Friction after the move, then the bounce of a landing faster than gravity.
fn apply_friction(world: &mut dyn BlockWorld, id: i32, fall_speed: f64) {
    let Some((base, _)) = orb_ref(world, id) else {
        return;
    };
    let facts = MoveFacts::for_kind(MotionKind::ExperienceOrb, base.no_gravity);
    let ground = f64::from(movement::ground_friction(
        world.as_dyn(),
        base,
        &base.physics,
        &facts,
    ));
    let drag = f64::from(facts.air_drag);
    let Some((base, _)) = orb_mut(world, id) else {
        return;
    };
    base.motion = Vec3::new(
        base.motion.x * ground,
        base.motion.y * drag,
        base.motion.z * ground,
    );
    if base.vertical_collision_below && fall_speed < -facts.gravity {
        base.motion.y = -fall_speed * 0.4;
    }
}

// =============================================================================================
// The pickup's rules
// =============================================================================================

/// `ItemStack.isDamaged`: damageable with some damage.
fn is_damaged(stack: &ItemStack) -> bool {
    is_damageable(stack) && stack.damage() > 0
}

/// `repairPlayerItems(player, amount)` over `equipment` (in [`EQUIPMENT_ORDER`]): one random
/// damaged item with an enchantment whose `repair_with_xp` effect covers its slot
/// (`EnchantmentHelper.getRandomItemWith`: one `nextInt` per call, one entry per such
/// enchantment) is repaired by the effect's durability (Mending: 2 per point) up to its damage;
/// the points left over (`amount − repaired × amount / durability`) go round again. Returns the
/// points left for the player's experience (0 once anything was picked) and marks the slots it
/// repaired in `changed`.
pub fn repair_player_items(
    equipment: &mut [ItemStack],
    amount: i32,
    random: &mut JavaRandom,
    changed: &mut [bool],
) -> i32 {
    let mut candidates = Vec::new();
    for (index, (slot, stack)) in EQUIPMENT_ORDER.iter().zip(equipment.iter()).enumerate() {
        if !is_damaged(stack) {
            continue;
        }
        for (enchantment, _) in item_enchantments(stack) {
            if !enchantment.values(REPAIR_WITH_XP).is_empty() && enchantment.matching_slot(*slot) {
                candidates.push(index);
            }
        }
    }
    if candidates.is_empty() {
        return amount;
    }
    let len = i32::try_from(candidates.len()).unwrap_or(i32::MAX);
    let pick = usize::try_from(random.next_int(len)).unwrap_or(0);
    let index = candidates[pick.min(candidates.len() - 1)];
    let stack = &mut equipment[index];
    let to_repair = repair_with_xp(stack, amount, random);
    let repaired = to_repair.min(stack.damage());
    if repaired > 0 {
        let damage = stack.damage() - repaired;
        stack.set(ComponentType::DAMAGE, ComponentValue::Int(damage));
        if let Some(flag) = changed.get_mut(index) {
            *flag = true;
        }
        let left = amount - repaired * amount / to_repair;
        if left > 0 {
            return repair_player_items(equipment, left, random, changed);
        }
    }
    0
}

#[cfg(test)]
mod tests;
