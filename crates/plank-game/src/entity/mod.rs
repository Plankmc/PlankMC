//! Non-player entities (M7 items; M10 design D5–D20, D41): the entity store in the domain.
//!
//! An [`Entity`] is a common [`EntityBase`] plus its [`EntityKind`]. Every simulated entity
//! lives in the [`store::EntityStore`] of the level's [`crate::world::WorldContext`], beside
//! the block-entity store, so every phase that holds a [`BlockWorld`] can query and change
//! entities with no new seam (D5). Players are not records: the application owns them and
//! they appear in the spatial index as player proxies ([`index::IndexEntry::Player`], D6) and
//! as [`crate::world::PlayerFacts`].
//!
//! The modules (D45; owners in the M10 design §3):
//!
//! * [`store`], [`index`], [`events`], [`nbt`], [`types`], [`data`]: the store, the spatial
//!   index, the outbox to the application, the disk codecs, the per-type facts and the
//!   synched-data layouts (ES);
//! * [`activation`]: Paper's entity activation range (EA);
//! * [`physics`]: `Entity.move`, collisions, the supporting block, block contact effects and
//!   fluids (MV, CF);
//! * [`item`], [`orb`], [`falling_block`], [`tnt`], [`static_entity`]: the kinds (IT, XP, FB,
//!   TN, ST);
//! * [`push_up`]: `Block.pushEntitiesUp` (RS).
//!
//! The entity phase of a tick ([`tick_entities`], D8 step 6b) runs after the block events and
//! before the block entities, like vanilla.

pub mod activation;
pub mod data;
pub mod events;
pub mod falling_block;
pub mod index;
pub mod item;
pub mod nbt;
pub mod orb;
pub mod physics;
pub mod push_up;
pub mod static_entity;
pub mod store;
pub mod tnt;
pub mod types;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use plank_data::shapes::Aabb;
use plank_nbt::Compound;
use plank_types::{BlockPos, ChunkPos, Vec3};

use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use index::Visibility;

/// Who an entity-facing rule acts on: a record of the store or a player proxy, by entity id
/// (D5, D6). Block hooks (`entity_inside`, `step_on`, `fall_on`), damage sources and the
/// explosion's victims name entities this way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntityRef {
    /// A record of the [`store::EntityStore`].
    Stored(i32),
    /// A player (owned by the application).
    Player(i32),
}

impl EntityRef {
    /// The entity id.
    pub const fn id(self) -> i32 {
        match self {
            Self::Stored(id) | Self::Player(id) => id,
        }
    }

    /// Whether this is a player.
    pub const fn is_player(self) -> bool {
        matches!(self, Self::Player(_))
    }
}

/// Why an entity left the level (`Entity.RemovalReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalReason {
    /// Killed (`KILLED`): not saved.
    Killed,
    /// Discarded (`DISCARDED`): not saved.
    Discarded,
    /// Its chunk unloaded (`UNLOADED_TO_CHUNK`): saved with the chunk.
    UnloadedToChunk,
    /// Left with a player (`UNLOADED_WITH_PLAYER`, ender pearls in M10b).
    UnloadedWithPlayer,
    /// Changed dimension (`CHANGED_DIMENSION`).
    ChangedDimension,
}

impl RemovalReason {
    /// `shouldDestroy`: the entity is gone for good.
    pub const fn should_destroy(self) -> bool {
        matches!(self, Self::Killed | Self::Discarded)
    }

    /// `shouldSave`: the entity is written with its chunk.
    pub const fn should_save(self) -> bool {
        matches!(self, Self::UnloadedToChunk)
    }
}

/// The application's entity id allocator, shared by players and every entity the rules
/// spawn (D5): a handle in [`crate::world::WorldContext::entity_ids`]. Ids start at 1.
#[derive(Debug, Clone)]
pub struct EntityIds(Arc<AtomicI32>);

impl Default for EntityIds {
    fn default() -> Self {
        Self(Arc::new(AtomicI32::new(1)))
    }
}

impl EntityIds {
    /// A fresh allocator whose first id is 1.
    pub fn new() -> Self {
        Self::default()
    }

    /// The next entity id (`Entity.ENTITY_COUNTER.incrementAndGet()`).
    pub fn next(&self) -> i32 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }

    /// The id the next call to [`EntityIds::next`] returns.
    pub fn peek(&self) -> i32 {
        self.0.load(Ordering::Relaxed)
    }
}

/// What every entity has (`Entity`'s fields; D5).
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent entity flags"
)]
pub struct EntityBase {
    /// The entity id.
    pub id: i32,
    /// The UUID (version 4 from the OS random, D3).
    pub uuid: u128,
    /// The `minecraft:entity_type` registry id.
    pub type_id: i32,
    /// Width of the box (`EntityDimensions.width`).
    pub width: f32,
    /// Height of the box (`EntityDimensions.height`).
    pub height: f32,
    /// Position: the bottom centre of the box.
    pub pos: Vec3,
    /// The position at the start of the tick (`xo`, `yo`, `zo`).
    pub old_pos: Vec3,
    /// Motion in blocks per tick (`deltaMovement`).
    pub motion: Vec3,
    /// Yaw (`yRot`).
    pub yaw: f32,
    /// Pitch (`xRot`).
    pub pitch: f32,
    /// Yaw at the start of the tick.
    pub old_yaw: f32,
    /// Pitch at the start of the tick.
    pub old_pitch: f32,
    /// `onGround`.
    pub on_ground: bool,
    /// `horizontalCollision`.
    pub horizontal_collision: bool,
    /// `verticalCollision`.
    pub vertical_collision: bool,
    /// `verticalCollisionBelow`.
    pub vertical_collision_below: bool,
    /// `minorHorizontalCollision`.
    pub minor_horizontal_collision: bool,
    /// `fallDistance` (a double since 1.21.5).
    pub fall_distance: f64,
    /// `remainingFireTicks` (saved as `Fire`).
    pub remaining_fire_ticks: i32,
    /// `Air`.
    pub air: i32,
    /// `TicksFrozen`.
    pub ticks_frozen: i32,
    /// `Invulnerable`.
    pub invulnerable: bool,
    /// `invulnerableTime`.
    pub invulnerable_time: i32,
    /// `NoGravity`.
    pub no_gravity: bool,
    /// `Silent`.
    pub silent: bool,
    /// `Glowing`.
    pub glowing: bool,
    /// `CustomName`, as stored.
    pub custom_name: Option<plank_nbt::Tag>,
    /// `CustomNameVisible`.
    pub custom_name_visible: bool,
    /// `HasVisualFire`.
    pub has_visual_fire: bool,
    /// `Tags`.
    pub tags: Vec<String>,
    /// `data`: the entity's custom data compound, when not empty.
    pub custom_data: Option<Compound>,
    /// `PortalCooldown`.
    pub portal_cooldown: i32,
    /// `tickCount` (not saved).
    pub tick_count: i32,
    /// Set once the entity left the level.
    pub removal: Option<RemovalReason>,
    /// `needsSync`: the tracker sends this tick's state.
    pub needs_sync: bool,
    /// `hurtMarked`: the tracker sends the motion to viewers and self at the next update.
    pub sync_velocity: bool,
    /// `ServerEntity` forces a position sync at the next update (a bounce, a teleport).
    pub sync_position: bool,
    /// `requiresPrecisePosition`: moves go out as `entity_position_sync`.
    pub requires_precise_position: bool,
    /// The synched data values and their dirty bits (D12).
    pub data: data::SynchedData,
    /// The `Passengers` list, kept opaque (D9).
    pub passengers: Vec<Compound>,
    /// Keys Plank does not own (Paper's `Paper.*`, `Bukkit.*`), written back unchanged (D9).
    pub unknown: Compound,
    /// What `Entity.move` remembers between calls (stuck speed, supporting block, piston
    /// deltas, this tick's movements, in water; not saved).
    pub physics: physics::movement::MoveState,
}

impl EntityBase {
    /// A fresh entity of type `type_id` at `pos` with a `width` × `height` box: vanilla's
    /// field defaults (300 air, −1 fire ticks for a non-living entity).
    pub fn new(id: i32, uuid: u128, type_id: i32, pos: Vec3, width: f32, height: f32) -> Self {
        Self {
            id,
            uuid,
            type_id,
            width,
            height,
            pos,
            old_pos: pos,
            motion: Vec3::default(),
            yaw: 0.0,
            pitch: 0.0,
            old_yaw: 0.0,
            old_pitch: 0.0,
            on_ground: false,
            horizontal_collision: false,
            vertical_collision: false,
            vertical_collision_below: false,
            minor_horizontal_collision: false,
            fall_distance: 0.0,
            remaining_fire_ticks: -1,
            air: 300,
            ticks_frozen: 0,
            invulnerable: false,
            invulnerable_time: 0,
            no_gravity: false,
            silent: false,
            glowing: false,
            custom_name: None,
            custom_name_visible: false,
            has_visual_fire: false,
            tags: Vec::new(),
            custom_data: None,
            portal_cooldown: 0,
            tick_count: 0,
            removal: None,
            needs_sync: false,
            sync_velocity: false,
            sync_position: false,
            requires_precise_position: false,
            data: data::SynchedData::default(),
            passengers: Vec::new(),
            unknown: Compound::new(),
            physics: physics::movement::MoveState::default(),
        }
    }

    /// The box (`makeBoundingBox`): `width` wide and `height` high, centred on the position.
    pub fn bounding_box(&self) -> Aabb {
        let half = f64::from(self.width) / 2.0;
        let height = f64::from(self.height);
        [
            self.pos.x - half,
            self.pos.y,
            self.pos.z - half,
            self.pos.x + half,
            self.pos.y + height,
            self.pos.z + half,
        ]
    }

    /// `Entity.blockPosition`: the floored position.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating, like Java's Mth.floor"
    )]
    pub fn block_pos(&self) -> BlockPos {
        BlockPos::new(
            self.pos.x.floor() as i32,
            self.pos.y.floor() as i32,
            self.pos.z.floor() as i32,
        )
    }

    /// Whether the entity is still in the level (`isAlive` for a non-living entity).
    pub const fn is_alive(&self) -> bool {
        self.removal.is_none()
    }
}

/// What kind of entity a record is (D5); M10b adds the projectiles, M11 the mobs.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityKind {
    /// `minecraft:item` (D13). The M7 item keeps its own copy of the common fields until IT
    /// (W2) moves them into the [`EntityBase`].
    Item(Box<item::ItemEntity>),
    /// `minecraft:experience_orb` (D15).
    ExperienceOrb(orb::ExperienceOrb),
    /// `minecraft:falling_block` (D17).
    FallingBlock(falling_block::FallingBlockEntity),
    /// `minecraft:tnt` (D18).
    PrimedTnt(tnt::PrimedTnt),
    /// A stored, unsimulated entity shown to clients (D41).
    Static(static_entity::StaticEntity),
}

/// One entity record of the store (D5).
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    /// The common fields.
    pub base: EntityBase,
    /// The kind and its own fields.
    pub kind: EntityKind,
}

impl Entity {
    /// The entity id.
    pub const fn id(&self) -> i32 {
        self.base.id
    }

    /// The box.
    pub fn bounding_box(&self) -> Aabb {
        self.base.bounding_box()
    }
}

/// The domain part of the entity phase (D8 step 6b, after the players' `commonTick` part the
/// application runs first): (b) lifecycle (arrivals, unloads, visibility), (c) activation,
/// (d) the tick list in order, each kind's tick with its block effects. Its side effects go to
/// the entity outbox ([`events::EntityEvents`]), drained by the application afterwards (drain
/// 2b). `/tick freeze` skips it (the application does not call it while frozen).
///
/// (b) refreshes the level's height in the index and, while the application does not push
/// chunk levels, pulls the levels of the occupied chunks from the world (not loaded: hidden;
/// block ticking: ticking; else tracked). (d) walks the tick list as it stood when the pass
/// started (entities appended during the pass tick next tick; entities removed or no longer
/// ticking are skipped): `commonTick` (old position and rotation, `tickCount + 1`,
/// `invulnerableTime − 1`), then, when [`activation::is_active`], the kind's tick, otherwise its
/// inactive tick. Primed TNT and falling blocks are never throttled. Static entities do
/// nothing. Items run the M7 item tick ([`item::ItemEntity::tick`]) until IT (W2) replaces it,
/// and Paper's inactive item tick (pickup delay, age, despawn) otherwise.
pub fn tick_entities(world: &mut dyn BlockWorld) {
    // (b) Lifecycle.
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    if !world.context_ref().entities.levels_pushed() {
        let levels: HashMap<ChunkPos, Visibility> = world
            .context_ref()
            .entities
            .occupied_chunks()
            .into_iter()
            .map(|chunk| (chunk, world_level(world, chunk)))
            .collect();
        world
            .context()
            .entities
            .pull_chunk_levels(|chunk| levels.get(&chunk).copied().unwrap_or(Visibility::Ticking));
    }
    // (c) Activation.
    activation::update_activation(world);
    // (d) The tick list.
    let list = world.context_ref().entities.tick_list().to_vec();
    for id in list {
        if world.context_ref().entities.is_ticking(id) {
            tick_entity(world, id);
        }
    }
}

/// The level of `chunk` as the world reports it (pull mode).
fn world_level(world: &dyn BlockWorld, chunk: ChunkPos) -> Visibility {
    let origin = BlockPos::new(chunk.x << 4, world.min_y(), chunk.z << 4);
    if !world.is_loaded(origin) {
        Visibility::Hidden
    } else if world.is_block_ticking(chunk) {
        Visibility::Ticking
    } else {
        Visibility::Tracked
    }
}

/// The kinds, without their fields.
#[derive(Clone, Copy)]
enum Kind {
    Item,
    Orb,
    Falling,
    Tnt,
    Static,
}

/// One entity of the tick list (`tickNonPassenger`).
fn tick_entity(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    if !entity.base.is_alive() {
        return;
    }
    common_tick(&mut entity.base);
    let kind = match entity.kind {
        EntityKind::Item(_) => Kind::Item,
        EntityKind::ExperienceOrb(_) => Kind::Orb,
        EntityKind::FallingBlock(_) => Kind::Falling,
        EntityKind::PrimedTnt(_) => Kind::Tnt,
        EntityKind::Static(_) => Kind::Static,
    };
    match kind {
        // Never throttled (D7, S4).
        Kind::Falling => falling_block::tick(world, id),
        Kind::Tnt => tnt::tick(world, id),
        Kind::Item if activation::is_active(world, id) => tick_item(world, id),
        Kind::Item => inactive_item_tick(world, id),
        Kind::Orb if activation::is_active(world, id) => orb::tick(world, id),
        // Static entities never tick; an inactive orb does nothing (`Entity.inactiveTick`,
        // S4).
        Kind::Static | Kind::Orb => {}
    }
}

/// `Entity`'s part of the level's per-entity tick (`commonTick`): the old position and
/// rotation, `tickCount + 1` and the invulnerable time's countdown.
fn common_tick(base: &mut EntityBase) {
    base.old_pos = base.pos;
    base.old_yaw = base.yaw;
    base.old_pitch = base.pitch;
    base.tick_count = base.tick_count.wrapping_add(1);
    if base.invulnerable_time > 0 {
        base.invulnerable_time -= 1;
    }
}

/// The blocks an M7 item collides with, over the world.
struct Blocks<'a>(&'a dyn BlockWorld);

impl item::BlockGetter for Blocks<'_> {
    fn block_state(&self, pos: BlockPos) -> u16 {
        self.0.state(pos)
    }

    fn min_y(&self) -> i32 {
        BlockWorld::min_y(self.0)
    }
}

/// The M7 item tick of the item `id` (IT replaces it in W2), on the level's entity random.
fn tick_item(world: &mut dyn BlockWorld, id: i32) {
    let Some(mut entity) = world.context().entities.take_record(id) else {
        return;
    };
    let mut random = std::mem::replace(&mut world.context().entity_random, JavaRandom::new(0));
    let result = match &mut entity.kind {
        EntityKind::Item(item) => item.tick(id, &Blocks(&*world), &mut random),
        _ => item::TickResult::Alive,
    };
    world.context().entity_random = random;
    sync_item_base(&mut entity);
    world.context().entities.put_back(entity);
    match result {
        item::TickResult::Alive => world.context().entities.moved(id),
        item::TickResult::Discarded => {
            remove_entity(world, id, RemovalReason::Discarded);
        }
    }
}

/// Paper's `ItemEntity.inactiveTick`: the pickup delay and the age count, the item despawns at
/// its lifetime; nothing moves.
fn inactive_item_tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(Entity {
        kind: EntityKind::Item(item),
        ..
    }) = world.context().entities.get_mut(id)
    else {
        return;
    };
    // The M7 item counts its own `tickCount` (the full tick advances it).
    item.tick_count = item.tick_count.wrapping_add(1);
    if item.pickup_delay > 0 && item.pickup_delay != item::INFINITE_PICKUP_DELAY {
        item.pickup_delay -= 1;
    }
    if item.age != item::INFINITE_LIFETIME {
        item.age += 1;
    }
    if item.age >= item::LIFETIME {
        remove_entity(world, id, RemovalReason::Discarded);
    }
}

/// Copies the M7 item's own moving fields into the base (the item's copy is the live one
/// until IT moves them, D5).
fn sync_item_base(entity: &mut Entity) {
    if let EntityKind::Item(item) = &entity.kind {
        let base = &mut entity.base;
        base.pos = Vec3::new(item.pos[0], item.pos[1], item.pos[2]);
        base.motion = Vec3::new(item.motion[0], item.motion[1], item.motion[2]);
        base.yaw = item.yaw;
        base.pitch = item.pitch;
        base.on_ground = item.on_ground;
        base.vertical_collision = item.vertical_collision;
        base.horizontal_collision = item.horizontal_collision;
        base.no_gravity = item.no_gravity;
    }
}

/// `addFreshEntity`: adds `entity` to the store (its id must come from
/// [`crate::world::WorldContext::entity_ids`]) and, when it is visible (its chunk is loaded),
/// queues [`events::EntityEvent::Spawned`] so the application pairs it at once (D8). Returns
/// its id.
pub fn add_fresh_entity(world: &mut dyn BlockWorld, entity: Entity) -> i32 {
    let context = world.context();
    let id = context.entities.add(entity);
    if context
        .entities
        .visibility(id)
        .is_some_and(Visibility::is_loaded)
    {
        context
            .events
            .entities
            .push(events::EntityEvent::Spawned { id });
    }
    id
}

/// `Entity.remove(reason)`: takes the entity `id` out of the store and, when it was visible,
/// queues [`events::EntityEvent::Removed`]. Returns the removed record.
pub fn remove_entity(world: &mut dyn BlockWorld, id: i32, reason: RemovalReason) -> Option<Entity> {
    let context = world.context();
    let visible = context
        .entities
        .visibility(id)
        .is_some_and(Visibility::is_loaded);
    let removed = context.entities.remove(id, reason)?;
    if visible {
        context
            .events
            .entities
            .push(events::EntityEvent::Removed { id, reason });
    }
    Some(removed)
}

#[cfg(test)]
mod tests;
