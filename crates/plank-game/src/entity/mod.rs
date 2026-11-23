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

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use plank_data::shapes::Aabb;
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use crate::world::BlockWorld;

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
    /// `Tags`.
    pub tags: Vec<String>,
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
            tags: Vec::new(),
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
/// W0 stub: the store holds no simulated kind yet (items still tick in the application), so
/// nothing happens. ES (W1) fills the lifecycle and the list, EA the activation.
pub fn tick_entities(world: &mut dyn BlockWorld) {
    let _ = world;
}
