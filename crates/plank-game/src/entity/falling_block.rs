//! Falling blocks (M10 design D17, EN §1.9): the entity's tick, its landing and the damage of
//! anvils, stalactites and falling blocks with `HurtEntities`. The block side (the fall tick,
//! `on_land`, `on_broken_after_fall`, the dragon egg) is [`crate::blocks::falling`].
//!
//! # `fall`
//!
//! [`fall`] is `FallingBlockEntity.fall`: the entity is built at the bottom centre of the cell
//! (a waterlogged block falls dry; its UUID is drawn first from the entity random), the cell
//! gets the fluid's legacy block with `setBlockAndUpdate`, **then** the entity is added, so its
//! spawn bundle precedes the hole's `block_update` (S1). The start position (synched index 8)
//! is set, so the pairing carries it; a summoned falling block has none (D12 amendment).
//!
//! # The tick
//!
//! There is no `baseTick` (no fire, no out-of-world check, no fluid pushing). A block state of
//! air is discarded at once. Otherwise: `Time + 1`; gravity 0.04 unless `NoGravity`; `move`
//! with the entity's move state, where a landing with a fall runs [`cause_fall_damage`] (like
//! `checkFallDamage`); the block contact pass; then:
//!
//! * a block inside an end portal asks for it before anything else; when it travels, nothing
//!   below happens (with Paper's `allow-unsafe-end-portal-teleportation` it happens too, on the
//!   side it left) and the motion keeps its drag for the traveller;
//! * concrete powder counts as landed in water when its cell holds water, or, moving faster
//!   than 1 block per tick, when a source-only ray from the old to the new position hits a
//!   cell holding water (that cell becomes the landing cell);
//! * on the ground (or so clipped): the motion is scaled by (0.7, −0.5, 0.7); in a moving
//!   piston nothing else happens. With `CancelDrop` the entity is discarded and the block's
//!   `on_broken_after_fall` runs. Otherwise the block is placed when the cell can be replaced
//!   (a directional context: down, the up face, no item), the block below is not free (always
//!   "not free" for concrete powder clipped into water) and the block survives there. A
//!   block with `waterlogged` landing in a water source is waterlogged. The placement is
//!   `setBlockAndUpdate`; the entity's viewers get `block_update` and `add_transient_block`
//!   at once ([`EntityEvent::AddTransientBlock`]), the entity is discarded, `on_land` runs and
//!   the `TileEntityData` keys are merged into the block entity (Paper filters game-master
//!   blocks, D2). A placement that changes nothing (with `DropItem` and `entity_drops`) and a
//!   block that cannot be placed break: the entity is discarded and, with `DropItem` and
//!   `entity_drops`, `on_broken_after_fall` runs and the block's item drops at the entity's
//!   position;
//! * in the air: after 100 ticks at or below `min_y` or above the build height, or after 600
//!   ticks (unless Paper's `Paper.AutoExpire` is false), the item drops (with `DropItem` and
//!   `entity_drops`) and the entity is discarded;
//! * what drops and breaks (the item, `on_broken_after_fall`) is the block the tick started
//!   with: an anvil chipped by the landing's fall damage drops its earlier stage;
//! * the motion is scaled by the float 0.98 (widened to a double, [`DRAG`]).
//!
//! # Damage
//!
//! [`cause_fall_damage`] (`causeFallDamage`): only with `HurtEntities`; the counted blocks are
//! `ceil(fall_distance − 1)` (nothing below 0); the damage is
//! `min(floor(blocks × FallHurtAmount), FallHurtMax)`. Every living, non-creative,
//! non-spectator entity in the box is hurt (players through the outbox's
//! [`EntityEvent::PlayerHurt`], stored living entities through their own hurt rules) with
//! `falling_anvil`, `falling_stalactite` or `falling_block`, the
//! falling block being the direct and causing entity. An anvil chips with a positive damage
//! and a draw of the entity random below `0.05 + 0.05 × blocks`; a damaged anvil is cancelled
//! instead (it breaks on landing). A summoned anvil has `FallHurtAmount 0` and never chips
//! (S7). The counted blocks come from the fall distance `Entity.move` accumulated (the moves
//! as floats), pinned by the tests for the chip rate (D17 amendment).

use std::sync::OnceLock;

use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, GameMode, Vec3};

use super::data::DataValue;
use super::events::EntityEvent;
use super::physics::inside;
use super::physics::movement::{self, MotionKind, MoveFacts, MoverType};
use super::{
    Entity, EntityBase, EntityKind, EntityRef, RemovalReason, add_fresh_entity, remove_entity,
};
use crate::blocks::falling;
use crate::blocks::families::state::{self, in_static_tag};
use crate::fire::portal::process::PortalKind;
use crate::fluids::state::fluid_state;
use crate::interaction::clip::{ClipFluid, clip};
use crate::living::damage::DamageSource;
#[cfg(test)]
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, relative};

/// Gravity per tick (`getDefaultGravity`).
pub const GRAVITY: f64 = 0.04;
/// The drag applied at the end of every tick (`getAirDrag`: the float 0.98 widened, so the
/// motion is scaled by 0.9800000190734863, not the double 0.98).
pub const DRAG: f64 = 0.98_f32 as f64;
/// Width and height of the box (`sized(0.98F, 0.98F)`).
pub const SIZE: f32 = 0.98;
/// Synched data index of the start position (`DATA_START_POS`).
pub const DATA_START_POS: u8 = 8;
/// `FallHurtMax`'s default.
pub const DEFAULT_FALL_DAMAGE_MAX: i32 = 40;
/// The age after which a falling block in the air expires.
pub const EXPIRE_TICKS: i32 = 600;
/// The age after which a falling block outside the build height expires.
pub const OUT_OF_WORLD_TICKS: i32 = 100;
/// Paper's key that keeps a falling block from expiring when false.
const AUTO_EXPIRE: &str = "Paper.AutoExpire";

/// The fields of a `minecraft:falling_block` (EN §1.9; Paper's `Paper.AutoExpire` stays in
/// the unknown keys).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "vanilla's independent flags")]
pub struct FallingBlockEntity {
    /// `BlockState`.
    pub state: u16,
    /// `Time`.
    pub time: i32,
    /// `DropItem`.
    pub drop_item: bool,
    /// `HurtEntities`.
    pub hurt_entities: bool,
    /// `FallHurtAmount`.
    pub fall_damage_per_distance: f32,
    /// `FallHurtMax`.
    pub fall_damage_max: i32,
    /// `TileEntityData`.
    pub block_data: Option<Compound>,
    /// `CancelDrop`.
    pub cancel_drop: bool,
    /// Where the block was when it started to fall (`startPos`, synched index 8).
    pub start_pos: BlockPos,
}

impl FallingBlockEntity {
    /// A block of `state` starting to fall from `start_pos` (`FallingBlockEntity.fall`'s
    /// defaults: drops its item, hurts nobody, 0 per block and 40 at most).
    pub const fn new(state: u16, start_pos: BlockPos) -> Self {
        Self {
            state,
            time: 0,
            drop_item: true,
            hurt_entities: false,
            fall_damage_per_distance: 0.0,
            fall_damage_max: DEFAULT_FALL_DAMAGE_MAX,
            block_data: None,
            cancel_drop: false,
            start_pos,
        }
    }

    /// `setHurtsEntities(amount, max)`.
    pub const fn set_hurts_entities(&mut self, per_distance: f32, max: i32) {
        self.hurt_entities = true;
        self.fall_damage_per_distance = per_distance;
        self.fall_damage_max = max;
    }

    /// `disableDrop`: the block breaks on landing, with no item.
    pub const fn disable_drop(&mut self) {
        self.cancel_drop = true;
    }
}

/// The `minecraft:entity_type` id of `minecraft:falling_block`.
pub fn falling_block_type_id() -> i32 {
    static ID: OnceLock<i32> = OnceLock::new();
    *ID.get_or_init(|| super::types::type_id("minecraft:falling_block").unwrap_or(-1))
}

/// The synched value of a start position (`BLOCK_POS`: the packed long, big-endian).
pub fn start_pos_value(pos: BlockPos) -> DataValue {
    DataValue::Encoded(pos.pack().to_be_bytes().to_vec())
}

/// A new falling-block record (`new FallingBlockEntity(level, x + 0.5, y, z + 0.5, state)`):
/// at the bottom centre of `pos`, no motion, `startPos` = `pos` (synched when it is not the
/// origin, the slot's default, so the pairing carries it).
pub fn new_entity(id: i32, uuid: u128, state: u16, pos: BlockPos) -> Entity {
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let mut base = EntityBase::new(id, uuid, falling_block_type_id(), at, SIZE, SIZE);
    if pos != BlockPos::new(0, 0, 0) {
        base.data.set(DATA_START_POS, start_pos_value(pos));
    }
    Entity {
        base,
        kind: EntityKind::FallingBlock(FallingBlockEntity::new(state, pos)),
    }
}

/// `FallingBlockEntity.fall(level, pos, state)`: the fluid's legacy block is written with
/// `setBlockAndUpdate`, **then** the entity is added (D17). Returns its id.
pub fn fall(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> Option<i32> {
    if !world.is_loaded(pos) {
        return None;
    }
    let falling_state = if state::has(state, "waterlogged") {
        state::with_bool(state, "waterlogged", false)
    } else {
        state
    };
    let context = world.context();
    let id = context.entity_ids.next();
    let uuid = insecure_uuid(&mut context.entity_random);
    let entity = new_entity(id, uuid, falling_state, pos);
    let hole = fluid_state(state).legacy_block();
    world.set_block_default(pos, hole, UpdateFlags::ALL);
    Some(add_fresh_entity(world, entity))
}

// =============================================================================================
// Record access
// =============================================================================================

/// The falling-block record `id`: its base and its kind fields.
fn falling_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<(&mut EntityBase, &mut FallingBlockEntity)> {
    match world.context().entities.get_mut(id)? {
        Entity {
            base,
            kind: EntityKind::FallingBlock(block),
        } => Some((base, block)),
        _ => None,
    }
}

fn falling_ref(world: &dyn BlockWorld, id: i32) -> Option<(&EntityBase, &FallingBlockEntity)> {
    match world.context_ref().entities.get(id)? {
        Entity {
            base,
            kind: EntityKind::FallingBlock(block),
        } => Some((base, block)),
        _ => None,
    }
}

/// Changes the falling-block record `id` (nothing for another kind or a missing record).
pub fn with_falling(
    world: &mut dyn BlockWorld,
    id: i32,
    f: impl FnOnce(&mut EntityBase, &mut FallingBlockEntity),
) {
    if let Some((base, block)) = falling_mut(world, id) {
        f(base, block);
    }
}

// =============================================================================================
// The tick
// =============================================================================================

/// One `FallingBlockEntity.tick` of the entity `id`; see the module documentation. `true`
/// when it left through an end portal.
pub fn tick(world: &mut dyn BlockWorld, id: i32) -> bool {
    let Some((_, block)) = falling_ref(world, id) else {
        return false;
    };
    if state::is_air(block.state) {
        remove_entity(world, id, RemovalReason::Discarded);
        return false;
    }
    let Some((base, block)) = falling_mut(world, id) else {
        return false;
    };
    // `Block block = blockState.getBlock()` before the move: what drops and breaks this tick,
    // even when the landing's fall damage chipped the anvil.
    let start_state = block.state;
    block.time = block.time.wrapping_add(1);
    if !base.no_gravity {
        base.motion.y -= GRAVITY;
    }
    move_and_touch(world, id);
    let alive = falling_ref(world, id).is_some_and(|(base, _)| base.is_alive());
    let travels = alive && leaves_through_end_portal(world, id);
    // Paper's `allow-unsafe-end-portal-teleportation`: the block that left still finishes its
    // tick here, while the traveller goes on.
    let unsupported = world.context_ref().environment.unsupported;
    if alive && !travels {
        after_move(world, id, start_state, Body::Stored);
    } else if travels && unsupported.allow_unsafe_end_portal_teleportation {
        after_move(world, id, start_state, Body::LeftBehind);
    }
    if !travels && let Some((base, _)) = falling_mut(world, id) {
        base.motion = Vec3::new(
            base.motion.x * DRAG,
            base.motion.y * DRAG,
            base.motion.z * DRAG,
        );
    }
    travels
}

/// The portal is asked inside the tick, after the move and before the landing: a block that
/// touched an end portal and reached the ground in one step travels and does not land.
fn leaves_through_end_portal(world: &mut dyn BlockWorld, id: i32) -> bool {
    let environment = &world.context_ref().environment;
    let leads_somewhere = environment.end_loaded || environment.level_id == "minecraft:the_end";
    let inside = falling_ref(world, id).is_some_and(|(base, _)| {
        base.portal
            .is_some_and(|p| p.kind == PortalKind::End && p.inside_this_tick)
    });
    leads_somewhere && inside && super::post_tick_portal(world, id)
}

/// Which record the rest of the tick acts on.
#[derive(Clone, Copy)]
enum Body {
    /// The stored entity.
    Stored,
    /// A block that left through an end portal: the stored record is the traveller's now, so
    /// it is only read.
    LeftBehind,
}

impl Body {
    /// The record the block's end works with; a stored one leaves the level.
    fn end(self, world: &mut dyn BlockWorld, id: i32) -> Option<Entity> {
        match self {
            Self::Stored => remove_entity(world, id, RemovalReason::Discarded),
            Self::LeftBehind => world.context_ref().entities.get(id).cloned(),
        }
    }
}

/// The move of the tick with the entity's move state (a landing with a fall runs
/// [`cause_fall_damage`] inside it, like `checkFallDamage`), then the block contact pass.
fn move_and_touch(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, _)) = falling_mut(world, id) else {
        return;
    };
    let facts = MoveFacts::for_kind(MotionKind::FallingBlock, base.no_gravity);
    let motion = base.motion;
    let mut state = std::mem::take(&mut base.physics);
    movement::move_with(world, id, &mut state, &facts, MoverType::SelfMove, motion);
    let Some((base, _)) = falling_mut(world, id) else {
        return;
    };
    base.physics = state;
    let Some((base, _)) = falling_mut(world, id) else {
        return;
    };
    let (old_pos, pos) = (base.old_pos, base.pos);
    let movements: Vec<(Vec3, Vec3)> = base
        .physics
        .take_movements(old_pos, pos)
        .into_iter()
        .map(|m| (m.from, m.to))
        .collect();
    // The block effects pass: the 26.4 fall step runs there (the move already ran it in
    // 26.3); its landing runs `FallingBlockEntity.causeFallDamage` inside.
    inside::apply_effects_from_blocks(world, EntityRef::Stored(id), &movements);
}

/// Whether `state` is a concrete powder (`ConcretePowderBlock`).
fn is_concrete_powder(state: u16) -> bool {
    state::name(state).ends_with("_concrete_powder")
}

/// The server part of the tick after the move: the landing or the timeouts (`start_state`:
/// the block at the start of the tick, which drops and breaks).
fn after_move(world: &mut dyn BlockWorld, id: i32, start_state: u16, body: Body) {
    let Some((base, block)) = falling_ref(world, id) else {
        return;
    };
    let mut pos = base.block_pos();
    let falling_state = block.state;
    let concrete = is_concrete_powder(falling_state);
    let mut clipped = concrete && state::is_water(world.state(pos));
    let motion = base.motion;
    let speed = motion.x * motion.x + motion.y * motion.y + motion.z * motion.z;
    if concrete && speed > 1.0 {
        let (from, to) = (base.old_pos, base.pos);
        if let Some(hit) = clip(world.as_dyn(), from, to, ClipFluid::SourceOnly)
            && state::is_water(world.state(hit.pos))
        {
            pos = hit.pos;
            clipped = true;
        }
    }
    let Some((base, block)) = falling_ref(world, id) else {
        return;
    };
    if base.on_ground || clipped {
        if matches!(body, Body::Stored) {
            with_falling(world, id, |base, _| {
                base.motion = Vec3::new(
                    base.motion.x * 0.7,
                    base.motion.y * -0.5,
                    base.motion.z * 0.7,
                );
            });
        }
        land(world, id, pos, concrete && clipped, start_state, body);
        return;
    }
    let time = block.time;
    let auto_expire = base.unknown.boolean(AUTO_EXPIRE).unwrap_or(true);
    let drop = block.drop_item && world.context_ref().rules.entity_drops;
    let max_y = world.min_y() + world.height() - 1;
    let outside = pos.y <= world.min_y() || pos.y > max_y;
    let expired = (time > OUT_OF_WORLD_TICKS && outside) || (time > EXPIRE_TICKS && auto_expire);
    if expired
        && let Some(removed) = body.end(world, id)
        && drop
    {
        spawn_block_item(world, &removed, start_state);
    }
}

/// The landing at `pos` (`clipped_into_water`: concrete powder clipped into water, which never
/// sees a free block below; `start_state`: the block at the start of the tick, whose item drops
/// and whose `on_broken_after_fall` runs when the block breaks).
fn land(
    world: &mut dyn BlockWorld,
    id: i32,
    pos: BlockPos,
    clipped_into_water: bool,
    start_state: u16,
    body: Body,
) {
    let here = world.state(pos);
    if state::name(here) == "minecraft:moving_piston" {
        return;
    }
    let Some((_, block)) = falling_ref(world, id) else {
        return;
    };
    let mut falling_state = block.state;
    let drop = block.drop_item && world.context_ref().rules.entity_drops;
    if block.cancel_drop {
        if let Some(removed) = body.end(world, id) {
            falling::broken_after_fall(world, pos, start_state, &removed);
        }
        return;
    }
    let replaceable = falling::can_be_replaced_on_landing(world.as_dyn(), here, pos);
    let below = world.state(relative(pos, Direction::Down));
    let free = falling::is_free(below) && !clipped_into_water;
    let survives =
        crate::blocks::families::can_survive(world.as_dyn(), falling_state, pos) && !free;
    if !(replaceable && survives) {
        if let Some(removed) = body.end(world, id)
            && drop
        {
            falling::broken_after_fall(world, pos, start_state, &removed);
            spawn_block_item(world, &removed, start_state);
        }
        return;
    }
    if state::has(falling_state, "waterlogged") && state::is_water_source(here) {
        falling_state = state::with_bool(falling_state, "waterlogged", true);
        if matches!(body, Body::Stored) {
            with_falling(world, id, |_, block| block.state = falling_state);
        }
    }
    if world.set_block_default(pos, falling_state, UpdateFlags::ALL) {
        let placed = world.state(pos);
        world
            .context()
            .events
            .entities
            .push(EntityEvent::AddTransientBlock {
                id,
                pos,
                state: placed,
            });
        let Some(removed) = body.end(world, id) else {
            return;
        };
        falling::landed(world, pos, falling_state, here, &removed);
        if let EntityKind::FallingBlock(block) = &removed.kind
            && let Some(data) = &block.block_data
        {
            merge_block_data(world, pos, falling_state, data);
        }
    } else if drop && let Some(removed) = remove_entity(world, id, RemovalReason::Discarded) {
        falling::broken_after_fall(world, pos, start_state, &removed);
        spawn_block_item(world, &removed, start_state);
    }
}

/// The block classes that are `GameMasterBlock`s (Paper's
/// `filter-bad-tile-entity-nbt-from-falling-blocks`, D2).
const GAME_MASTER_CLASSES: [&str; 5] = [
    "CommandBlock",
    "StructureBlock",
    "JigsawBlock",
    "TestBlock",
    "TestInstanceBlock",
];

/// Whether `state` is a game-master block (command, structure, jigsaw and test blocks).
pub fn is_game_master_block(state: u16) -> bool {
    plank_data::physics::block_of_state(state)
        .is_some_and(|b| GAME_MASTER_CLASSES.contains(&b.class))
}

/// The `TileEntityData` merge after a placement: each key replaces the block entity's
/// (`saveWithoutMetadata`, put, `loadWithComponents`: the id and position stay), then
/// `setChanged`. Paper drops the data of game-master blocks (D2): it filters them when the
/// entity is read, Plank when the block lands (the same blocks in the world).
fn merge_block_data(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    falling_state: u16,
    data: &Compound,
) {
    if is_game_master_block(falling_state) {
        return;
    }
    let Some(entity) = world.block_entity_mut(pos) else {
        return;
    };
    for (key, value) in data.iter() {
        if matches!(key, "id" | "x" | "y" | "z") {
            continue;
        }
        entity.nbt.insert(key, value.clone());
    }
    let placed = world.state(pos);
    if !state::is_air(placed) {
        let block = crate::world::block_id(placed);
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block);
    }
}

/// `spawnAtLocation(level, block)`: the block's item at the entity's position, with the
/// default item motion and pickup delay (nothing for a block without an item).
fn spawn_block_item(world: &mut dyn BlockWorld, entity: &Entity, falling_state: u16) {
    let Some(item) = plank_data::blocks::block_index(falling_state)
        .and_then(plank_data::items::block_item)
        .filter(|&item| item != 0)
        .and_then(|item| ItemId::from_raw(u32::from(item)))
    else {
        return;
    };
    let motion = super::item::default_motion(&mut world.context().entity_random);
    let pos = entity.base.pos;
    let spec = super::item::SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion,
        pickup_delay: super::item::DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    super::item::spawn(world, ItemStack::of(item, 1), &spec);
}

// =============================================================================================
// Damage
// =============================================================================================

/// The counted blocks of a fall (`Mth.ceil(fallDistance − 1)`).
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.ceil saturates like the cast"
)]
pub fn counted_blocks(fall_distance: f64) -> i32 {
    (fall_distance - 1.0).ceil() as i32
}

/// The damage of a fall of `blocks` counted blocks
/// (`min(floor(blocks × per_distance), max)`).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "vanilla's float arithmetic and Mth.floor"
)]
pub fn fall_damage(blocks: i32, per_distance: f32, max: i32) -> f32 {
    let floored = (blocks as f32 * per_distance).floor() as i32;
    floored.min(max) as f32
}

/// The chance an anvil chips after a fall of `blocks` counted blocks.
#[allow(clippy::cast_precision_loss, reason = "vanilla's float arithmetic")]
pub fn chip_chance(blocks: i32) -> f32 {
    0.05 + blocks as f32 * 0.05
}

/// `AnvilBlock.damage`: anvil → chipped → damaged → `None` (the facing kept).
pub fn damaged_anvil(state: u16) -> Option<u16> {
    let next = match state::name(state) {
        "minecraft:anvil" => "minecraft:chipped_anvil",
        "minecraft:chipped_anvil" => "minecraft:damaged_anvil",
        _ => return None,
    };
    let mut out = state::default_of(next)?;
    if let Some(facing) = state::get(state, "facing") {
        out = state::with(out, "facing", facing);
    }
    Some(out)
}

/// The damage type of a falling block of `state` (`Fallable.getFallDamageSource`).
fn damage_kind(state: u16) -> &'static str {
    if in_static_tag(state, "minecraft:anvil") {
        "minecraft:falling_anvil"
    } else if falling::is_speleothem(state) {
        "minecraft:falling_stalactite"
    } else {
        "minecraft:falling_block"
    }
}

/// `FallingBlockEntity.causeFallDamage(fallDistance, …)`; see the module documentation. The
/// block's multiplier does not apply (vanilla ignores it).
pub fn cause_fall_damage(world: &mut dyn BlockWorld, id: i32, fall_distance: f64) {
    let Some((base, block)) = falling_ref(world, id) else {
        return;
    };
    if !block.hurt_entities {
        return;
    }
    let blocks = counted_blocks(fall_distance);
    if blocks < 0 {
        return;
    }
    let damage = fall_damage(
        blocks,
        block.fall_damage_per_distance,
        block.fall_damage_max,
    );
    let falling_state = block.state;
    // The source's position is the block entity's: a player's hurt is applied after the
    // entity is gone.
    let at = base.pos;
    let aabb = base.bounding_box();
    // `level.getEntities(this, box, NO_CREATIVE_OR_SPECTATOR and LIVING_ENTITY_STILL_ALIVE)`:
    // every living entity in the box in query order; players keep their filter and their
    // deferred hurt, stored living entities (mobs, armor stands) are hurt where they stand.
    let entities = &world.context_ref().entities;
    let mut targets: Vec<EntityRef> = Vec::new();
    for entry in entities.query(&aabb, |entry| entry.id() != id) {
        match entry {
            crate::entity::index::IndexEntry::Player(target) => {
                if world.players().iter().any(|p| {
                    p.entity_id == target
                        && p.alive
                        && !p.spectator
                        && !matches!(p.game_mode, GameMode::Creative | GameMode::Spectator)
                }) {
                    targets.push(EntityRef::Player(target));
                }
            }
            crate::entity::index::IndexEntry::Entity(target) => {
                if let Some(entity) = entities.get(target)
                    && entity.base.is_alive()
                    && (matches!(entity.kind, EntityKind::Mob(_))
                        || crate::entity::static_entity::armor_stand::is_armor_stand(entity))
                {
                    targets.push(EntityRef::Stored(target));
                }
            }
        }
    }
    let source = DamageSource {
        direct: Some(EntityRef::Stored(id)),
        causing: Some(EntityRef::Stored(id)),
        position: Some(at),
        ..DamageSource::of(damage_kind(falling_state))
    };
    for target in targets {
        match target {
            EntityRef::Player(target) => {
                world
                    .context()
                    .events
                    .entities
                    .push(EntityEvent::PlayerHurt {
                        target,
                        source: source.clone(),
                        amount: damage,
                    });
            }
            EntityRef::Stored(target) => {
                inside::hurt_stored(world, target, &source, damage);
            }
        }
    }
    if in_static_tag(falling_state, "minecraft:anvil")
        && damage > 0.0
        && world.context().entity_random.next_float() < chip_chance(blocks)
    {
        match damaged_anvil(falling_state) {
            Some(chipped) => with_falling(world, id, |_, block| block.state = chipped),
            None => with_falling(world, id, |_, block| block.cancel_drop = true),
        }
    }
}

#[cfg(test)]
mod tests;
