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
//! M10b (design B8, B9) adds [`projectile`] (the 13 projectile kinds), [`cloud`] (area effect
//! clouds) and [`players`] (the player port the entity phase passes to the kinds that hurt or
//! change players at once).
//!
//! M11a (design §2) adds [`mob`] (the mob record, [`EntityKind::Mob`]) and [`ai`] (goals,
//! brains, navigation and pathfinding).
//!
//! M11c2 (BB) adds [`boss_bar`]: the boss bar state and the packet operations it queues for
//! the application.
//!
//! The entity phase of a tick ([`tick_entities`], D8 step 6b) runs after the block events and
//! before the block entities, like vanilla.

pub mod activation;
pub mod ai;
pub mod attachments;
pub mod boss_bar;
pub mod cloud;
pub mod collider;
pub mod data;
pub mod display;
pub mod events;
pub mod falling_block;
pub mod fangs;
pub mod index;
pub mod interaction;
pub mod item;
pub mod leash;
pub mod lightning;
pub mod mob;
pub mod mount;
pub mod multipart;
pub mod name_tag;
pub mod nbt;
pub mod ominous_item_spawner;
pub mod orb;
pub mod physics;
pub mod pick_result;
pub mod players;
pub mod potion_targets;
pub mod projectile;
pub mod push_up;
pub mod riding;
pub mod spawn_util;
pub mod static_entity;
pub mod store;
pub mod tnt;
pub mod transformation;
pub mod types;
pub mod vehicle;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use plank_data::shapes::Aabb;
use plank_nbt::Compound;
use plank_types::{BlockPos, ChunkPos, Vec3};

use crate::world::BlockWorld;
use index::Visibility;
use players::PlayerPort;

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
    /// Despawned (`DESPAWN`): not saved.
    Despawn,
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
        matches!(self, Self::Killed | Self::Discarded | Self::Despawn)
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

    /// Gives `entity` the next id, and a dragon's parts the eight after it
    /// ([`mob::kinds::ender_dragon::parts::reserve`]). Returns the entity's id.
    pub fn assign(&self, entity: &mut Entity) -> i32 {
        entity.base.id = self.next();
        mob::kinds::ender_dragon::parts::reserve(self, entity);
        entity.base.id
    }

    /// The id the next call to [`EntityIds::next`] returns.
    pub fn peek(&self) -> i32 {
        self.0.load(Ordering::Relaxed)
    }

    /// Reserves `count` ids for a multipart entity's parts (`EnderDragon`: each
    /// `EnderDragonPart`'s constructor takes the next id) and returns the first: the parts
    /// take `first .. first + count`. A negative count reserves nothing.
    pub fn reserve_ids(&self, count: i32) -> i32 {
        self.0.fetch_add(count.max(0), Ordering::Relaxed)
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
    /// `isInPowderSnow`: set by the inside pass for any touched powder snow, cleared at the
    /// start of the base tick.
    pub in_powder_snow: bool,
    /// `wasInPowderSnow`: the flag of the previous tick.
    pub was_in_powder_snow: bool,
    /// `Invulnerable`.
    pub invulnerable: bool,
    /// `invulnerableTime`.
    pub invulnerable_time: i32,
    /// `NoGravity`.
    pub no_gravity: bool,
    /// `Silent`.
    pub silent: bool,
    /// `extinguishSoundCooldown` (26.4; not saved): ticks until the fire-extinguished sound
    /// may play again.
    pub extinguish_sound_cooldown: i32,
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
    /// `boardingCooldown`: ticks left before the entity may ride again
    /// without force (60 after leaving a vehicle, `Entity.BOARDING_COOLDOWN`).
    pub boarding_cooldown: i32,
    /// `SwingState.currentSwing`'s effect-modified duration in ticks;
    /// `None` when no swing is running (not saved).
    pub swing_current: Option<i32>,
    /// `SwingState.ticks`: ticks since the running swing started (not saved).
    pub swing_ticks: i32,
    /// `portalProcess` (not saved; M12 Q2).
    pub portal: Option<crate::fire::portal::process::PortalProcess>,
    /// `lastKnownSpeed` and `lastKnownPosition` (not saved; [`Self::compute_speed`]).
    pub known_speed: KnownSpeed,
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
    /// The `Passengers` list, kept opaque (D9): the authoritative opaque passengers,
    /// written once by the root save next to the stored passenger ids.
    pub passengers: Vec<Compound>,
    /// M11b (design D11): the stored vehicle this entity rides ([`mount`]).
    pub vehicle: Option<i32>,
    /// M11b (design D11): the stored passengers riding it, in order ([`mount`]).
    pub passenger_ids: Vec<i32>,
    /// Keys Plank does not own (Paper's `Paper.*`, `Bukkit.*`), written back unchanged (D9).
    pub unknown: Compound,
    /// Paper's `spawnReason` (saved as `Paper.SpawnReason`): why this entity was spawned,
    /// `None` until it is added with a reason or loaded (the mob codec applies Paper's load
    /// default there). The natural-spawn caps read it.
    pub spawn_reason: Option<crate::hooks::SpawnReason>,
    /// What `Entity.move` remembers between calls (stuck speed, supporting block, piston
    /// deltas, this tick's movements, in water; not saved).
    pub physics: physics::movement::MoveState,
    /// An armor stand's `lastHit` game time (not saved): the wobble window starts here.
    pub last_hit: i64,
    /// An armor stand's equipment as the trackers last saw it (not saved): `None` until the
    /// first detection, which takes the current one.
    pub last_equipment: Option<
        Vec<(
            plank_items::components::equippable::EquipmentSlot,
            plank_items::ItemStack,
        )>,
    >,
    /// An armor stand's attribute map as the trackers last sent it (not saved): `None` until
    /// the first detection, which takes the current one.
    pub last_attributes: Option<crate::attribute::map::AttributeMap>,
}

/// The synched data index of `Entity.DATA_POSE`, the same for every entity type.
const DATA_POSE_INDEX: u8 = 6;

/// `Entity.lastKnownSpeed` with what `computeSpeed` needs for it (56 bytes per entity).
#[derive(Debug, Clone, Copy)]
pub struct KnownSpeed {
    /// `lastKnownPosition`; a NaN x stands for none.
    position: Vec3,
    /// `lastKnownSpeed`: the position change between the last two base ticks.
    speed: Vec3,
    /// The box and pose seen at the last base tick: a change of either stands for a
    /// `refreshDimensions` call, which forgets the position.
    shape: u64,
}

impl Default for KnownSpeed {
    fn default() -> Self {
        Self {
            position: Vec3::new(f64::NAN, 0.0, 0.0),
            speed: Vec3::default(),
            shape: 0,
        }
    }
}

/// Runtime state only: equality of entity records does not read it.
impl PartialEq for KnownSpeed {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl EntityBase {
    /// `Entity.computeSpeed`, the first step of `baseTick`: an entity that does not run its
    /// base tick (inactive, static, falling block, primed TNT) keeps what it had.
    pub fn compute_speed(&mut self) {
        let pose = match self.data.get(DATA_POSE_INDEX) {
            Some(data::DataValue::Int(pose)) => pose.cast_unsigned(),
            _ => 0,
        };
        let shape = (u64::from(self.width.to_bits()) << 32 | u64::from(self.height.to_bits()))
            .wrapping_add(u64::from(pose).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let known = &mut self.known_speed;
        if shape != known.shape {
            known.shape = shape;
            known.position.x = f64::NAN;
        }
        let last = if known.position.x.is_nan() {
            self.pos
        } else {
            known.position
        };
        known.speed = Vec3::new(
            self.pos.x - last.x,
            self.pos.y - last.y,
            self.pos.z - last.z,
        );
        known.position = self.pos;
    }

    /// `lastKnownSpeed`, in blocks per tick.
    pub const fn last_known_speed(&self) -> Vec3 {
        self.known_speed.speed
    }

    /// `lastKnownPosition = null` of `reapplyPosition`, which every server teleport runs: the
    /// next base tick's speed is zero. The current speed stays.
    pub const fn forget_known_position(&mut self) {
        self.known_speed.position.x = f64::NAN;
    }

    /// A fresh entity of type `type_id` at `pos` with a `width` × `height` box: vanilla's
    /// field defaults (300 air, 0 fire ticks: `-getFireImmuneTicks()` is 0 for every entity but
    /// a player).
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
            remaining_fire_ticks: 0,
            air: 300,
            ticks_frozen: 0,
            in_powder_snow: false,
            was_in_powder_snow: false,
            invulnerable: false,
            invulnerable_time: 0,
            no_gravity: false,
            silent: false,
            extinguish_sound_cooldown: 0,
            glowing: false,
            custom_name: None,
            custom_name_visible: false,
            has_visual_fire: false,
            tags: Vec::new(),
            custom_data: None,
            portal_cooldown: 0,
            boarding_cooldown: 0,
            swing_current: None,
            swing_ticks: 0,
            portal: None,
            known_speed: KnownSpeed::default(),
            tick_count: 0,
            removal: None,
            needs_sync: false,
            sync_velocity: false,
            sync_position: false,
            requires_precise_position: false,
            data: data::SynchedData::default(),
            passengers: Vec::new(),
            vehicle: None,
            passenger_ids: Vec::new(),
            unknown: Compound::new(),
            spawn_reason: None,
            physics: physics::movement::MoveState::default(),
            last_hit: i64::MIN / 2,
            last_equipment: None,
            last_attributes: None,
        }
    }

    /// The box (`makeBoundingBox`): `width` wide and `height` high, centred on the position.
    /// A negative size (an interaction's) gives the sorted box, as `new AABB` does.
    pub fn bounding_box(&self) -> Aabb {
        let half = f64::from(self.width.abs()) / 2.0;
        let height = f64::from(self.height);
        [
            self.pos.x - half,
            self.pos.y + height.min(0.0),
            self.pos.z - half,
            self.pos.x + half,
            self.pos.y + height.max(0.0),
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

    /// `Entity.addTag`: adds `tag` unless it is already there or the entity already
    /// holds [`MAX_ENTITY_TAG_COUNT`] tags. Whether it was added.
    pub fn add_tag(&mut self, tag: &str) -> bool {
        if self.tags.len() >= MAX_ENTITY_TAG_COUNT || self.tags.iter().any(|t| t == tag) {
            return false;
        }
        self.tags.push(tag.to_owned());
        true
    }

    /// `Entity.removeTag`: removes `tag`. Whether it was there.
    pub fn remove_tag(&mut self, tag: &str) -> bool {
        if let Some(at) = self.tags.iter().position(|t| t == tag) {
            self.tags.remove(at);
            true
        } else {
            false
        }
    }
}

/// `Entity.MAX_ENTITY_TAG_COUNT`: the most scoreboard tags one entity may hold (the
/// `Tags` list codec is limited to the same count).
pub const MAX_ENTITY_TAG_COUNT: usize = 1024;

/// What kind of entity a record is (D5); M10b adds the projectiles and clouds (B8), M11a the
/// mobs.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityKind {
    /// `minecraft:item` (D13).
    Item(Box<item::ItemEntity>),
    /// `minecraft:experience_orb` (D15).
    ExperienceOrb(orb::ExperienceOrb),
    /// `minecraft:falling_block` (D17).
    FallingBlock(falling_block::FallingBlockEntity),
    /// `minecraft:tnt` (D18).
    PrimedTnt(tnt::PrimedTnt),
    /// A stored, unsimulated entity shown to clients (D41).
    Static(static_entity::StaticEntity),
    /// A boat or minecart (M11d SK-V).
    Vehicle(vehicle::Vehicle),
    /// One of the 13 projectile kinds (M10b B8).
    Projectile(Box<projectile::Projectile>),
    /// `minecraft:area_effect_cloud` (M10b B8, B25).
    AreaEffectCloud(cloud::AreaEffectCloud),
    /// A mob (M11a design §3.1).
    Mob(Box<mob::Mob>),
    /// `minecraft:lightning_bolt` (M11c1 SK; LT simulates it).
    Lightning(lightning::LightningBolt),
    /// `minecraft:evoker_fangs` (M11c1 SK; IS simulates it).
    Fangs(fangs::EvokerFangs),
    /// `minecraft:ominous_item_spawner` (v1.0 gaps): the item an ominous trial spawner
    /// shoots out.
    OminousItemSpawner(ominous_item_spawner::OminousItemSpawner),
    /// A block, item or text display.
    Display(Box<display::Display>),
    /// `minecraft:interaction`.
    Interaction(interaction::Interaction),
    /// `minecraft:marker`, which has only the common fields and is never sent.
    Marker,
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

    /// The box: a frame's or painting's comes from its block and facing.
    pub fn bounding_box(&self) -> Aabb {
        match &self.kind {
            EntityKind::Static(stored) => stored.bounding_box(&self.base),
            _ => self.base.bounding_box(),
        }
    }
}

/// The domain part of the entity phase (D8 step 6b, after the players' `commonTick` part the
/// application runs first): (b) lifecycle (arrivals, unloads, visibility), (c) activation,
/// (d) the tick list in order, each kind's tick with its block effects. Its side effects go to
/// the entity outbox ([`events::EntityEvents`]), drained by the application afterwards (drain
/// 2b). While `/tick freeze` holds the game the application calls [`tick_ridden_entities`]
/// instead.
///
/// (b) refreshes the level's height in the index and, while the application does not push
/// chunk levels, pulls the levels of the occupied chunks from the world (not loaded: hidden;
/// block ticking: ticking; else tracked). (d) walks the tick list as it stood when the pass
/// started (entities appended during the pass tick next tick; entities removed or no longer
/// ticking are skipped): for a mob `checkDespawn` ([`mob::despawn::check_despawn`]), `commonTick` (old position and rotation, `tickCount + 1`,
/// `invulnerableTime − 1`), then, when [`activation::is_active`], the kind's tick, otherwise its
/// inactive tick. Primed TNT, falling blocks and lightning bolts are never throttled. Items run [`item::tick`], or Paper's inactive item tick ([`item::inactive_tick`]:
/// pickup delay, age, despawn) when inactive.
///
/// M10b (B8, B9): `players` is the port to the players the projectile and cloud ticks hurt
/// and change at once. An inactive projectile runs [`projectile::inactive_tick`]; an inactive
/// cloud only ends ([`cloud::inactive_tick`]).
pub fn tick_entities(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort) {
    tick_list(world, players, |_| true);
}

/// [`tick_entities`] while the game does not run normally (`/tick freeze`):
/// `TickRateManager.isEntityFrozen` holds every entity that is no player and carries none,
/// directly or through its passengers. `riders` are the level's riding players with the
/// vehicle each rides. Every entity under such a player goes through the pass as usual
/// (`checkDespawn` included), and its vehicle chain's root ticks all its passengers, the
/// ones that carry no player too (`tickPassenger` does not ask). Without a rider no entity
/// ticks, but the activation boxes are still refreshed: Paper does that on every server tick,
/// marking the entities in range and refilling the wake-up budgets. Returns the ids of the
/// ticking trees.
pub fn tick_ridden_entities(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    riders: &[(i32, i32)],
) -> BTreeSet<i32> {
    let mut carriers = BTreeSet::new();
    for &(player, vehicle) in riders {
        let (mut passenger, mut below) = (player, Some(vehicle));
        while let Some(id) = below {
            if !mount::carries(world.as_dyn(), id, passenger) || !carriers.insert(id) {
                break;
            }
            passenger = id;
            below = world
                .context_ref()
                .entities
                .get(id)
                .and_then(|e| e.base.vehicle);
        }
    }
    let store = &world.context_ref().entities;
    let mut trees: Vec<i32> = carriers
        .iter()
        .copied()
        .filter(|&id| store.get(id).is_some_and(|e| e.base.vehicle.is_none()))
        .collect();
    let mut ticking = BTreeSet::new();
    while let Some(id) = trees.pop() {
        if let Some(entity) = store.get(id)
            && ticking.insert(id)
        {
            trees.extend_from_slice(&entity.base.passenger_ids);
        }
    }
    if carriers.is_empty() {
        activation::update_activation(world);
    } else {
        tick_list(world, players, |id| carriers.contains(&id));
    }
    ticking
}

/// The pass of [`tick_entities`] over the listed entities that `runs` allows.
fn tick_list(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, runs: impl Fn(i32) -> bool) {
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
        // A held entity (a portal traveller waiting in this level) does not tick.
        if runs(id)
            && world.context_ref().entities.is_ticking(id)
            && !world.context_ref().entities.is_frozen(id)
        {
            tick_entity(world, players, id);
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
    /// A display, interaction or marker: its tick does nothing of its own.
    Inert,
    Vehicle,
    Projectile,
    Cloud,
    Mob,
    Lightning,
    Fangs,
    OminousItemSpawner,
}

/// One entity of the tick list (`tickNonPassenger`).
fn tick_entity(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    if !entity.base.is_alive() {
        return;
    }
    let is_mob = matches!(entity.kind, EntityKind::Mob(_));
    // The level's `checkDespawn` before the entity's tick, throttled or not (M11a: a mob's
    // `noActionTime` reset near a player).
    if is_mob {
        mob::despawn::check_despawn(world, id);
    }
    // M11b (design D11): a passenger ticks with its vehicle; one whose vehicle left stops
    // riding and ticks on its own.
    if let Some(vehicle) = world
        .context_ref()
        .entities
        .get(id)
        .and_then(|e| e.base.vehicle)
    {
        if mount::carries(world.as_dyn(), vehicle, id) {
            return;
        }
        mount::dismount(world, id);
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    common_tick(&mut entity.base);
    let kind = kind_of(&entity.kind);
    // Paper's activation check, made once (falling blocks, TNT and lightning bolts are never
    // throttled).
    let active = match kind {
        Kind::Falling | Kind::Tnt | Kind::Lightning => true,
        Kind::Static
        | Kind::Inert
        | Kind::Cloud
        | Kind::Item
        | Kind::Orb
        | Kind::Mob
        | Kind::Fangs
        | Kind::OminousItemSpawner
        | Kind::Projectile
        | Kind::Vehicle => activation::is_active(world, id),
    };
    // `baseTick`'s first step, which falling blocks, primed TNT and inert entities never run.
    if active
        && !matches!(kind, Kind::Falling | Kind::Tnt | Kind::Inert)
        && let Some(entity) = world.context().entities.get_mut(id)
    {
        entity.base.compute_speed();
    }
    run_kind(world, players, id, kind, active);
    // M11b (design D11): `tickPassenger` for each passenger (`/ride` seats on any entity).
    mount::tick_passengers(world, players, id, active);
}

/// The kind's tick, or its inactive tick when not `active`, then what follows a tick: the
/// portal and a multipart mob's child hitboxes.
fn run_kind(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    kind: Kind,
    active: bool,
) {
    match kind {
        // A falling block that left through an end portal has had its portal step.
        Kind::Falling if active => {
            if falling_block::tick(world, id) {
                return;
            }
        }
        Kind::Tnt if active => tnt::tick(world, id),
        Kind::Projectile if active => projectile::tick(world, players, id),
        Kind::Projectile => projectile::inactive_tick(world, players, id),
        Kind::Cloud if active => cloud::tick(world, players, id),
        Kind::Item if active => item::tick(world, id),
        Kind::Item => item::inactive_tick(world, id),
        Kind::Orb if active => orb::tick(world, id),
        // M11a: the mob tick, or Paper's inactive mob tick (design D12).
        Kind::Mob if active => mob::tick::tick(world, players, id),
        Kind::Mob => mob::tick::inactive_tick(world, players, id),
        // M11c1: the bolt (LT) and the fangs (IS).
        Kind::Lightning if active => lightning::tick(world, players, id),
        Kind::Fangs if active => fangs::tick(world, players, id),
        Kind::OminousItemSpawner if active => ominous_item_spawner::tick(world, id),
        // M11d SK-V: the boat or minecart (never throttled by Paper's activation range; a
        // rider of an inactive vehicle is).
        Kind::Vehicle if active => vehicle::tick::tick(world, players, id),
        // v1.0: a frame or painting checks that it survives every 101 ticks, an armor stand
        // falls and burns; the other static entities never tick.
        Kind::Static if active => static_entity::tick(world, id),
        Kind::Cloud => cloud::inactive_tick(world, id),
        // Every other inactive kind does nothing (`Entity.inactiveTick`, S4).
        Kind::Falling
        | Kind::Tnt
        | Kind::Orb
        | Kind::Static
        | Kind::Inert
        | Kind::Lightning
        | Kind::Fangs
        | Kind::OminousItemSpawner
        | Kind::Vehicle => {}
    }
    // Paper's `postTick` (M12 Q2): the portal of a live entity. Static and inert entities
    // are not simulated and keep their stored portal state.
    if active && !matches!(kind, Kind::Static | Kind::Inert) {
        post_tick_portal(world, id);
    }
    // M11c2 MP: a multipart mob's child hitboxes follow its final position this tick (the
    // parent's tick placed them; the index sees them for collisions and damage routing).
    if matches!(kind, Kind::Mob) {
        sync_parts(world, id);
    }
}

/// `rideTick` (or the inactive tick) of a passenger that is no mob, its motion already zeroed
/// by the caller, which also places it on its vehicle afterwards.
fn ride_tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, active: bool) {
    let Some(kind) = world
        .context_ref()
        .entities
        .get(id)
        .map(|e| kind_of(&e.kind))
    else {
        return;
    };
    run_kind(world, players, id, kind, active);
    // `LivingEntity.rideTick` resets the fall distance; the armor stand is the only living
    // entity that is no mob.
    if let Some(entity) = world.context().entities.get_mut(id)
        && matches!(entity.kind, EntityKind::Static(_))
    {
        entity.base.fall_distance = 0.0;
    }
}

fn kind_of(kind: &EntityKind) -> Kind {
    match kind {
        EntityKind::Item(_) => Kind::Item,
        EntityKind::ExperienceOrb(_) => Kind::Orb,
        EntityKind::FallingBlock(_) => Kind::Falling,
        EntityKind::PrimedTnt(_) => Kind::Tnt,
        EntityKind::Static(_) => Kind::Static,
        EntityKind::Display(_) | EntityKind::Interaction(_) | EntityKind::Marker => Kind::Inert,
        EntityKind::Vehicle(_) => Kind::Vehicle,
        EntityKind::Projectile(_) => Kind::Projectile,
        EntityKind::AreaEffectCloud(_) => Kind::Cloud,
        EntityKind::Mob(_) => Kind::Mob,
        EntityKind::Lightning(_) => Kind::Lightning,
        EntityKind::Fangs(_) => Kind::Fangs,
        EntityKind::OminousItemSpawner(_) => Kind::OminousItemSpawner,
    }
}

/// M11c2 MP: re-files the child hitboxes of the multipart mob `id` after its tick, from the
/// part list in its record. The list is cloned out first: the store is borrowed again to file
/// it.
fn sync_parts(world: &mut dyn BlockWorld, id: i32) {
    let parts = match world.context_ref().entities.get(id) {
        Some(Entity {
            kind: EntityKind::Mob(mob),
            ..
        }) => mob.mob.parts.clone(),
        _ => None,
    };
    if let Some(parts) = parts {
        world.context().entities.sync_parts(id, &parts);
    }
}

/// `Entity.handlePortal` of a stored entity (Paper's `postTick`): the cooldown counts down
/// and a fired portal goes to the entity outbox ([`events::EntityEvent::Portal`]); `true`
/// when one fired.
fn post_tick_portal(world: &mut dyn BlockWorld, id: i32) -> bool {
    use crate::fire::portal::process::{dimension_changing_delay, handle_portal};
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    if !portal_alive(entity) || (entity.base.portal.is_none() && entity.base.portal_cooldown <= 0) {
        return false;
    }
    // Asked while the riders are still on (`handlePortal` restarts it before the travel).
    let delay = dimension_changing_delay(world.as_dyn(), entity);
    let Some(entity) = world.context().entities.get_mut(id) else {
        return false;
    };
    let can_use = can_use_portal(entity);
    let base = &mut entity.base;
    if let Some(fired) = handle_portal(
        &mut base.portal_cooldown,
        &mut base.portal,
        can_use,
        0,
        delay,
    ) {
        world
            .context()
            .events
            .entities
            .push(events::EntityEvent::Portal {
                id,
                kind: fired.kind,
                entry: fired.entry,
            });
        return true;
    }
    false
}

/// Whether a stored entity is alive for portal purposes: still in the level and, for a
/// living record, above zero health (`LivingEntity.isAlive` carries the health part, and
/// `canUsePortal` reads it). A dying mob does not start or continue a portal journey.
pub fn portal_alive(entity: &Entity) -> bool {
    entity.base.is_alive()
        && !matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health <= 0.0)
}

/// `canUsePortal(false)` of a stored entity (official 26.3 and 26.4 alike):
/// `ThrowableProjectile` always may; the wither, the ender dragon and the fishing bobber
/// never (Paper keeps the wither at never unless a plugin sets its portal flag, which no
/// plugin API here does); every other entity only alive, not a passenger, not sleeping
/// (a living entity), and a creaking not while bound to its heart.
pub fn can_use_portal(entity: &Entity) -> bool {
    use crate::entity::physics::inside::is_type;
    use crate::entity::projectile::ProjectileKind;
    let type_id = entity.base.type_id;
    if let EntityKind::Projectile(projectile) = &entity.kind
        && matches!(
            projectile.kind,
            ProjectileKind::Snowball(_)
                | ProjectileKind::IceBall(_)
                | ProjectileKind::Egg(_)
                | ProjectileKind::EnderPearl(_)
                | ProjectileKind::ExperienceBottle(_)
                | ProjectileKind::SplashPotion(_)
                | ProjectileKind::LingeringPotion(_)
        )
    {
        return true;
    }
    if is_type(type_id, "minecraft:wither")
        || is_type(type_id, "minecraft:ender_dragon")
        || is_type(type_id, "minecraft:fishing_bobber")
    {
        return false;
    }
    if !portal_alive(entity) || entity.base.vehicle.is_some() {
        return false;
    }
    if let EntityKind::Mob(mob) = &entity.kind {
        if mob.mob.sleeping_pos.is_some() {
            return false;
        }
        if is_type(type_id, "minecraft:creaking")
            && crate::entity::mob::kinds::creaking::is_heart_bound(mob)
        {
            return false;
        }
    }
    true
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
    if base.boarding_cooldown > 0 {
        base.boarding_cooldown -= 1;
    }
    // `SwingState.tick`: the running swing advances and expires.
    if let Some(current) = base.swing_current {
        let ticks = base.swing_ticks;
        base.swing_ticks += 1;
        if ticks > current {
            base.swing_current = None;
        }
    }
}

/// `SwingState.startIfAble`: whether a swing of `duration` ticks (already
/// effect-modified) may start now — a swing cannot restart in the first
/// half of the running one. On a start the running swing's duration is
/// replaced and its tick count reset.
pub fn start_swing(base: &mut EntityBase, duration: i32) -> bool {
    if let Some(current) = base.swing_current
        && base.swing_ticks <= current / 2
        && base.swing_ticks > 0
    {
        return false;
    }
    base.swing_current = Some(duration);
    base.swing_ticks = 0;
    true
}

/// `addFreshEntity`: adds `entity` to the store (its id must come from
/// [`crate::world::WorldContext::entity_ids`]) and, when it is visible (its chunk is loaded,
/// or its chunk's level is still to be pushed: [`store::EntityStore::announces_spawn`]),
/// queues [`events::EntityEvent::Spawned`] so the application pairs it at once (D8). Returns
/// its id.
pub fn add_fresh_entity(world: &mut dyn BlockWorld, entity: Entity) -> i32 {
    let context = world.context();
    let id = context.entities.add(entity);
    if context.entities.announces_spawn(id) {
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
    // The family's removal hook before the riding part: a chest boat (or container minecart)
    // drops its contents when destroyed (`AbstractChestBoat.remove`).
    if reason.should_destroy() {
        vehicle::tick::remove_kind(world, id);
    }
    // M11b (design D11): `setRemoved`'s riding part (the unload paths keep the relation, which
    // the vehicle's save carries).
    if !matches!(
        reason,
        RemovalReason::UnloadedToChunk | RemovalReason::UnloadedWithPlayer
    ) {
        mount::on_removing(world, id, reason.should_destroy());
    }
    let context = world.context();
    let visible = context
        .entities
        .visibility(id)
        .is_some_and(Visibility::is_loaded);
    let removed = context.entities.remove(id, reason)?;
    if context.events.entities.hurt_names(id) {
        context.events.entities.keep_departed(removed.clone());
    }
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
