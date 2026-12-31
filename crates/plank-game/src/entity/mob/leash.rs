//! Leash behaviour (M11d LD): attaching and dropping a lead, the fence knot, the elastic
//! pull and the close-range follow, following the behaviour of the official 26.3 `Leashable`
//! with Paper's unleash reasons. The tick runs for every leashable entity: mobs from their
//! tick and vehicles (boats, minecarts) from theirs, with only the entity's own overrides
//! differing (a mob sets its home, follows and drops goal flags; a vehicle does none of it).
//!
//! # The holder
//!
//! A leash is data on the leashed mob ([`LeashData`], SK-V): the holder is an entity UUID or a
//! knot block position. It is resolved every tick through the entity store's UUID map or a
//! spatial query for the knot at that block. A saved leash whose holder is not loaded yet
//! keeps the identity and links when the holder loads. A holder that was linked and leaves
//! the level (destroyed, see [`holder_removed`]; quit, death, unload or change of dimension,
//! see [`holders_gone`]) takes the [`UnleashReason::HolderGone`] path, as does a spectator
//! player (see [`holder_spectator`]).
//!
//! # The tick
//!
//! [`tick`] runs between the mob's base tick and `aiStep` (26.3 runs it at the end of
//! `Entity.baseTick`). A saved knot holder whose knot is missing is recreated on a fence
//! (`LeashFenceKnotEntity.getOrCreateKnot`). Then, with a resolved, live holder:
//!
//! * the distance is the box-centre distance of the two entities;
//! * `whenLeashedTo` sets a mob's home to the holder's block (radius 5);
//! * over 12 blocks the lead breaks ([`UnleashReason::Distance`], the lead-break sound at the
//!   holder, the MOVE goal flag off);
//! * over `6 - holder width - mob width` the elastic spring pulls the mob (see `spring`);
//! * otherwise the mob follows the holder: MOVE enabled, navigation to within 2 blocks at
//!   speed 1;
//! * finally the mob's yaw turns by the angular momentum and the momentum is dampened by the
//!   angular friction (block friction × 0.91 on the ground, 0.8 in liquid, 0.91 in air).
//!
//! # The lead item
//!
//! [`bind_player_mobs`] is `LeadItem.bindPlayerMobs` (a lead used on a fence): every leashable
//! within 32 blocks held by the player attaches to the knot at that block (created when
//! missing, discarded again when nothing attached). [`interact`] is `Entity.interact`'s leash
//! part: sneaking with a leashable attaches the player's mobs to it, a lead attaches or
//! detaches, shears cut.
//!
//! # Gaps
//!
//! The panic check of the close-range follow is not modelled. A player holder's yaw is not in
//! the level facts (0 until the leash tick asks the player port). Paper's leash events are
//! `entity.leash` and `entity.unleash` (a player's tie/unleash; the holder-gone and distance reasons ignore a
//! cancel, as Paper does).

use std::collections::HashSet;
use std::hash::BuildHasher;

use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use crate::entity::ai::goal::MOVE;
use crate::entity::ai::{MobAi, Navigator};
use crate::entity::leash::{
    AXIS_SPECIFIC_ELASTICITY, ENTITY_ATTACHMENT_POINT, Holder, LEASH_ELASTIC_DIST,
    LEASH_TOO_FAR_DIST, LEASHER_ATTACHMENT_POINT, LeashData, MAXIMUM_ALLOWED_LEASHED_DIST,
    SHARED_QUAD_ATTACHMENT_POINTS, STIFFNESS, TORSIONAL_ELASTICITY,
};
use crate::entity::players::PlayerPort;
use crate::entity::static_entity::{StaticEntity, StaticKind};
use crate::entity::store::EntityStore;
use crate::entity::{self, EntityKind, EntityRef, RemovalReason, add_fresh_entity, remove_entity};
use crate::hooks::{Decision, Leash, PlayerRef, Unleash};
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, PlayerFacts};

/// Why a leash was cut, for Paper's leash events.
pub use crate::hooks::UnleashReason;

/// A resolved leash holder as the rules read it.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the holder"
)]
pub struct HolderView {
    /// The holder's entity reference (a stored record or a player).
    pub holder: EntityRef,
    /// Position (feet).
    pub pos: Vec3,
    /// Delta movement (zero for a `NoAI` mob holder: `getHolderMovement`).
    pub motion: Vec3,
    /// Yaw in degrees.
    pub yaw: f32,
    /// Box width.
    pub width: f32,
    /// Box height.
    pub height: f32,
    /// The holder mob has `NoAI`.
    pub no_ai: bool,
    /// The holder is a fence knot.
    pub is_knot: bool,
    /// The holder supports the quad leash as a holder (a ghast).
    pub quad_holder: bool,
    /// The knot's block, or the holder's block.
    pub block: BlockPos,
    /// Whether the holder can interact with the level (`canInteractWithLevel`).
    pub alive: bool,
}

impl HolderView {
    /// The holder's box (`makeBoundingBox`).
    pub fn bounding_box(&self) -> [f64; 6] {
        let half = f64::from(self.width) / 2.0;
        [
            self.pos.x - half,
            self.pos.y,
            self.pos.z - half,
            self.pos.x + half,
            self.pos.y + f64::from(self.height),
            self.pos.z + half,
        ]
    }
}

// =============================================================================================
// Small vector helpers (Java's Vec3 semantics)
// =============================================================================================

/// `Vec3.length`.
fn length(v: Vec3) -> f64 {
    (v.x * v.x + v.y * v.y + v.z * v.z).sqrt()
}

/// `Vec3.normalize`: zero below `1e-5`.
fn normalize(v: Vec3) -> Vec3 {
    let len = length(v);
    if len < f64::from(1.0e-5_f32) {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / len, v.y / len, v.z / len)
    }
}

/// `Vec3.dot`.
fn dot(a: Vec3, b: Vec3) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

/// `a + b`.
fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

/// `a - b`.
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

/// `v * s`.
fn scale(v: Vec3, s: f64) -> Vec3 {
    Vec3::new(v.x * s, v.y * s, v.z * s)
}

/// `v * (x, y, z)` (component-wise).
fn multiply(v: Vec3, other: Vec3) -> Vec3 {
    Vec3::new(v.x * other.x, v.y * other.y, v.z * other.z)
}

/// `Vec3.yRot`: rotates the lateral components by `radians` (a float angle; vanilla uses
/// `Mth.cos`/`Mth.sin`, the exact table of [`crate::util::mth`]).
fn y_rot(v: Vec3, radians: f32) -> Vec3 {
    let cos = f64::from(crate::util::mth::cos(radians));
    let sin = f64::from(crate::util::mth::sin(radians));
    Vec3::new(v.x * cos + v.z * sin, v.y, v.z * cos - v.x * sin)
}

/// The centre of a box (`AABB.getCenter`).
fn box_center(b: &[f64; 6]) -> Vec3 {
    // `Mth.lerp(0.5, min, max)` = `min + 0.5 * (max - min)`, as AABB.getCenter computes it.
    let mid = |min: f64, max: f64| min + 0.5 * (max - min);
    Vec3::new(mid(b[0], b[3]), mid(b[1], b[4]), mid(b[2], b[5]))
}

/// `(float)(Math.PI / 180.0)`: degrees to radians with vanilla's float rounding.
#[allow(clippy::cast_possible_truncation, reason = "Java's float cast")]
const DEG_TO_RAD: f32 = (std::f64::consts::PI / 180.0) as f32;

/// `Mth.floor`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

// =============================================================================================
// Holder resolution
// =============================================================================================

/// A stored entity as a holder view, `None` when it left the store.
fn stored_view(world: &dyn BlockWorld, id: i32) -> Option<HolderView> {
    let entity = world.context_ref().entities.get(id)?;
    let base = &entity.base;
    let mut view = HolderView {
        holder: EntityRef::Stored(id),
        pos: base.pos,
        motion: crate::entity::riding::known_movement(world, id),
        yaw: base.yaw,
        width: base.width,
        height: base.height,
        no_ai: false,
        is_knot: false,
        quad_holder: false,
        block: base.block_pos(),
        alive: base.is_alive(),
    };
    match &entity.kind {
        EntityKind::Mob(mob) => {
            view.no_ai = mob.mob.no_ai;
            view.quad_holder = supports_quad_leash_as_holder(mob);
            view.alive = view.alive && mob.living.health > 0.0 && !mob.living.is_dead_or_dying();
        }
        EntityKind::Static(stored) => {
            view.is_knot = stored.kind() == Some(StaticKind::LeashKnot);
            if let Some(block) = stored.block_pos() {
                view.block = block;
            }
        }
        _ => {}
    }
    Some(view)
}

/// A player holder from the level's facts (the game crate does not know the player's yaw).
fn player_view(world: &dyn BlockWorld, facts: &PlayerFacts) -> HolderView {
    let b = facts.bounding_box;
    #[allow(clippy::cast_possible_truncation, reason = "the box extents are small")]
    let (width, height) = ((b[3] - b[0]) as f32, (b[4] - b[1]) as f32);
    HolderView {
        holder: EntityRef::Player(facts.entity_id),
        pos: facts.feet,
        motion: crate::entity::riding::player_known_movement(
            world,
            facts.entity_id,
            facts.vehicle,
            facts.known_movement,
        ),
        yaw: 0.0,
        width,
        height,
        no_ai: false,
        is_knot: false,
        quad_holder: false,
        block: BlockPos::new(
            floor(facts.feet.x),
            floor(facts.feet.y),
            floor(facts.feet.z),
        ),
        alive: facts.alive && !facts.spectator,
    }
}

/// The knot entity at `pos`, in the box vanilla searches around the block.
pub fn find_knot(world: &dyn BlockWorld, pos: BlockPos) -> Option<i32> {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let around = [x - 1.0, y - 1.0, z - 1.0, x + 1.0, y + 1.0, z + 1.0];
    world
        .context_ref()
        .entities
        .entities_in(&around, |entity| is_knot_at(entity, pos))
        .first()
        .copied()
}

/// Whether `entity` is a leash knot hanging on `pos`.
fn is_knot_at(entity: &entity::Entity, pos: BlockPos) -> bool {
    match &entity.kind {
        EntityKind::Static(stored) => {
            stored.kind() == Some(StaticKind::LeashKnot) && stored.block_pos() == Some(pos)
        }
        _ => false,
    }
}

/// `LeashFenceKnotEntity.getOrCreateKnot`: the knot at `pos`, created (as a static record) when
/// missing.
pub fn get_or_create_knot(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<i32> {
    if let Some(id) = find_knot(world.as_dyn(), pos) {
        return Some(id);
    }
    let type_id = entity::types::type_id("minecraft:leash_knot")?;
    let info = entity::types::info(type_id)?;
    let id = world.context().entity_ids.next();
    let uuid = crate::util::uuid::insecure_uuid(&mut world.context().entity_random);
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.375,
        f64::from(pos.z) + 0.5,
    );
    let raw = plank_nbt::Compound::new()
        .with("id", "minecraft:leash_knot")
        .with(
            "block_pos",
            plank_nbt::Tag::IntArray(vec![pos.x, pos.y, pos.z]),
        );
    let record = entity::Entity {
        base: entity::EntityBase::new(id, uuid, type_id, at, info.width, info.height),
        kind: EntityKind::Static(StaticEntity { raw }),
    };
    Some(add_fresh_entity(world, record))
}

/// Resolves a stored holder to a live view: an entity by UUID (a record or a player), a knot
/// by block.
pub fn resolve_holder(world: &dyn BlockWorld, holder: Holder) -> Option<HolderView> {
    match holder {
        Holder::Entity(uuid) => {
            if let Some(id) = world.context_ref().entities.id_of_uuid(uuid) {
                stored_view(world, id)
            } else {
                world
                    .players()
                    .iter()
                    .find(|player| player.uuid == uuid)
                    .map(|facts| player_view(world, facts))
            }
        }
        Holder::Knot(pos) => find_knot(world, pos).and_then(|id| stored_view(world, id)),
    }
}

// =============================================================================================
// The leash data of a mob
// =============================================================================================

/// Queues the `set_entity_link` of `id` to its viewers (`holder` 0: unleashed).
fn queue_link(world: &mut dyn BlockWorld, id: i32, holder: Option<i32>) {
    world
        .context()
        .events
        .entities
        .push(entity::events::EntityEvent::LeashLink {
            id,
            holder: holder.unwrap_or(0),
        });
}

/// The stored leashable `id`'s leash data (a clone): a mob's or a vehicle's, `None` when it
/// has none or is not leashable.
fn leash_of(world: &dyn BlockWorld, id: i32) -> Option<LeashData> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Mob(mob) => mob.mob.leash.clone(),
        EntityKind::Vehicle(vehicle) => vehicle.leash.clone(),
        _ => None,
    }
}

/// The saved holder of a stored leashable entity, if any.
fn saved_holder_of(entity: &entity::Entity) -> Option<Holder> {
    match &entity.kind {
        EntityKind::Mob(mob) => mob.mob.leash.as_ref().and_then(LeashData::holder),
        EntityKind::Vehicle(vehicle) => vehicle.leash.as_ref().and_then(LeashData::holder),
        _ => None,
    }
}

/// Whether the mob `id`'s leash holder was resolved since its data was read.
fn holder_resolved(world: &dyn BlockWorld, id: i32) -> bool {
    leash_of(world, id).is_some_and(|data| data.is_resolved())
}

/// The cut of a leash whose holder or leashed entity can no longer interact with the level:
/// the lead drops unless `entity_drops` is off.
fn cut_holder_gone(world: &mut dyn BlockWorld, id: i32) {
    let reason = if leashee_alive(world.as_dyn(), id) {
        UnleashReason::HolderGone
    } else {
        UnleashReason::LeashedGone
    };
    let drop = world.context_ref().rules.entity_drops;
    drop_leash(world, id, drop, reason);
}

/// The entities `uuids` leave their level for good as holders: players that quit, die,
/// respawn or see the end credits, mobs that unload or change dimension. Every loaded entity
/// of `entities` whose live holder is one of them cuts its leash at its next leash tick. A
/// saved, not yet resolved leash is left to relink or time out.
pub fn holders_gone<S: BuildHasher>(entities: &mut EntityStore, uuids: &HashSet<u128, S>) {
    for_each_held(
        entities,
        |holder| uuids.contains(&holder),
        LeashData::mark_holder_gone,
    );
}

/// The player `uuid` became a spectator, or stopped being one before the leash tick of what
/// it holds. Called for every level, since the holder may be in another one.
pub fn holder_spectator(entities: &mut EntityStore, uuid: u128, spectator: bool) {
    for_each_held(
        entities,
        |holder| holder == uuid,
        |data| data.set_holder_spectator(spectator),
    );
}

/// Runs `mark` on the live leash of every loaded entity held by an entity `holds` accepts.
fn for_each_held(
    entities: &mut EntityStore,
    holds: impl Fn(u128) -> bool,
    mark: impl Fn(&mut LeashData),
) {
    let held: Vec<i32> = entities
        .iter()
        .filter(
            |entity| matches!(saved_holder_of(entity), Some(Holder::Entity(uuid)) if holds(uuid)),
        )
        .map(|entity| entity.base.id)
        .collect();
    for id in held {
        let data = match entities.get_mut(id).map(|entity| &mut entity.kind) {
            Some(EntityKind::Mob(mob)) => mob.mob.leash.as_mut(),
            Some(EntityKind::Vehicle(vehicle)) => vehicle.leash.as_mut(),
            _ => None,
        };
        if let Some(data) = data.filter(|data| data.is_resolved()) {
            mark(data);
        }
    }
}

/// Marks the leashable `id`'s leash holder resolved (a live attachment).
fn mark_resolved(world: &mut dyn BlockWorld, id: i32) {
    if holder_resolved(world.as_dyn(), id) {
        return;
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        match &mut entity.kind {
            EntityKind::Mob(mob) => {
                if let Some(data) = mob.mob.leash.as_mut() {
                    data.mark_resolved();
                }
            }
            EntityKind::Vehicle(vehicle) => {
                if let Some(data) = vehicle.leash.as_mut() {
                    data.mark_resolved();
                }
            }
            _ => {}
        }
    }
}

/// A saved lead to a fence finds its knot (`restoreLeashFromSave`): the viewers get the link,
/// which the pairing could not send while the knot did not exist.
fn restore_knot_link(world: &mut dyn BlockWorld, id: i32, knot: i32) {
    if !holder_resolved(world.as_dyn(), id) {
        queue_link(world, id, Some(knot));
        mark_resolved(world, id);
    }
}

/// Stores the leashable `id`'s leash data (`None` clears it): a mob's or a vehicle's.
fn store_leash(world: &mut dyn BlockWorld, id: i32, data: Option<LeashData>) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    match &mut entity.kind {
        EntityKind::Mob(mob) => mob.mob.leash = data,
        EntityKind::Vehicle(vehicle) => vehicle.leash = data,
        _ => {}
    }
}

/// The lead item stack.
fn lead_stack() -> ItemStack {
    plank_items::ItemId::from_name("minecraft:lead")
        .map_or_else(ItemStack::default, |id| ItemStack::of(id, 1))
}

/// `Mob.canBeLeashed`: not an `Enemy` (the hostile mobs), with the kinds' own answers.
/// `base` is the mob's own record (its riders decide for the mounts a mob can control).
pub fn can_be_leashed(
    world: &dyn BlockWorld,
    base: &entity::EntityBase,
    mob: &entity::mob::Mob,
) -> bool {
    use entity::mob::species::Species;
    // `Hoglin.canBeLeashed`, `Zoglin.canBeLeashed`: true although they are enemies.
    if matches!(mob.species, Species::Hoglin(_) | Species::Zoglin(_)) {
        return true;
    }
    if mob.species.is_enemy() {
        return false;
    }
    match &mob.species {
        // `AmbientCreature.canBeLeashed` (the bat).
        Species::Bat(_) => false,
        // `WaterAnimal.canBeLeashed`, overridden by the dolphin, the squid, the axolotl.
        Species::Dolphin(_) | Species::Squid(_) | Species::GlowSquid(_) | Species::Axolotl(_) => {
            true
        }
        // A fish or a tadpole cannot be leashed.
        species if is_water_animal(species) => false,
        // `Panda.canBeLeashed`, `Turtle.canBeLeashed`, `AbstractVillager.canBeLeashed`.
        Species::Panda(_)
        | Species::Turtle(_)
        | Species::Villager(_)
        | Species::WanderingTrader(_) => false,
        // `SulfurCube.canBeLeashed`: only with a body item.
        Species::SulfurCube(data) => data.has_body,
        // `CamelHusk.canBeLeashed`: not while a mob controls it.
        Species::CamelHusk(_) => !is_mob_controlled(world, base),
        // `ZombieHorse.canBeLeashed`: tamed, or no mob controls it.
        Species::ZombieHorse(data) => data.horse.tame.tame || !is_mob_controlled(world, base),
        // M11d NT: `Nautilus.canBeLeashed` (not aggravated); the zombie refuses a
        // mob-controlled one too.
        Species::Nautilus(_) => !is_aggravated(mob),
        Species::ZombieNautilus(data) => !is_aggravated(mob) && !data.base.mob_controlled,
        // `Wolf.canBeLeashed`: not while angry (`NeutralMob.isAngry`: an end time ahead).
        Species::Wolf(data) => {
            let end = data.anger.end_time;
            !(end > 0 && end - world.game_time() > 0)
        }
        // Every other mob: leashable.
        _ => true,
    }
}

/// `isMobControlled`: the first passenger is a mob.
fn is_mob_controlled(world: &dyn BlockWorld, base: &entity::EntityBase) -> bool {
    base.passenger_ids
        .first()
        .is_some_and(|first| entity_mob(world, *first).is_some())
}

/// Whether `species` is a `WaterAnimal` (the autonomous water creatures). The dolphin, the
/// squid and the axolotl override it in [`can_be_leashed`].
fn is_water_animal(species: &entity::mob::species::Species) -> bool {
    use entity::mob::species::Species;
    matches!(
        species,
        Species::Cod(_)
            | Species::Salmon(_)
            | Species::TropicalFish(_)
            | Species::Pufferfish(_)
            | Species::Tadpole(_)
    )
}

/// `AbstractNautilus.isAggravated`: the brain has an anger target or an attack target.
fn is_aggravated(mob: &entity::mob::Mob) -> bool {
    use entity::ai::brain::memory::MemoryId;
    mob.ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .is_some_and(|brain| {
            brain.memories.has(MemoryId::AngryAt) || brain.memories.has(MemoryId::AttackTarget)
        })
}

/// `supportQuadLeash`: whether `id` has four leash attachment points: the horses, the donkey,
/// the mule, the camel and the camel husk (`AbstractHorse`), but not the llamas, which switch
/// it off; the sniffer; and the boats and rafts.
pub fn supports_quad_leash(world: &dyn BlockWorld, id: i32) -> bool {
    use crate::entity::vehicle::record::VehicleKind;
    use entity::mob::species::Species;
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    match &entity.kind {
        EntityKind::Vehicle(vehicle) => matches!(vehicle.kind, VehicleKind::Boat { .. }),
        EntityKind::Mob(mob) => matches!(
            mob.species,
            Species::Horse(_)
                | Species::Donkey(_)
                | Species::Mule(_)
                | Species::SkeletonHorse(_)
                | Species::ZombieHorse(_)
                | Species::Camel(_)
                | Species::CamelHusk(_)
                | Species::Sniffer(_)
        ),
        _ => false,
    }
}

/// `supportQuadLeashAsHolder`: the ghast and happy ghast hold leashes at four points.
pub fn supports_quad_leash_as_holder(mob: &entity::mob::Mob) -> bool {
    use entity::mob::species::Species;
    matches!(mob.species, Species::Ghast(_) | Species::HappyGhast(_))
}

/// The mob's elastic distance: 6, or 10 for a ghast or happy ghast.
pub fn elastic_distance(mob: &entity::mob::Mob) -> f64 {
    use entity::mob::species::Species;
    if matches!(mob.species, Species::Ghast(_) | Species::HappyGhast(_)) {
        10.0
    } else {
        LEASH_ELASTIC_DIST
    }
}

/// The mob's snap distance: 12, or 16 for a ghast or happy ghast.
pub fn snap_distance(mob: &entity::mob::Mob) -> f64 {
    use entity::mob::species::Species;
    if matches!(mob.species, Species::Ghast(_) | Species::HappyGhast(_)) {
        16.0
    } else {
        LEASH_TOO_FAR_DIST
    }
}

/// `leashDistanceTo(holder)`: the box-centre distance.
pub fn leash_distance_to(leashee: &[f64; 6], holder: &HolderView) -> f64 {
    let holder = holder.bounding_box();
    length(sub(box_center(leashee), box_center(&holder)))
}

/// `canHaveALeashAttachedTo(entity)`: not itself, within the maximum distance, leashable.
pub fn can_have_leash_attached_to(world: &dyn BlockWorld, id: i32, holder: &HolderView) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    if is_boat(world, id) {
        return boat_reaches(&entity.base, holder);
    }
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    holder.holder.id() != id
        && leash_distance_to(&entity.base.bounding_box(), holder) <= MAXIMUM_ALLOWED_LEASHED_DIST
        && can_be_leashed(world, &entity.base, mob)
}

/// Whether the stored entity `id` is a boat or raft, the leashable vehicles (`AbstractBoat`
/// is the only one; a minecart takes no lead).
fn is_boat(world: &dyn BlockWorld, id: i32) -> bool {
    use crate::entity::vehicle::record::VehicleKind;
    world.context_ref().entities.get(id).is_some_and(|entity| {
        matches!(&entity.kind, EntityKind::Vehicle(vehicle)
            if matches!(vehicle.kind, VehicleKind::Boat { .. }))
    })
}

/// `canHaveALeashAttachedTo` of a boat: not itself, and no farther than where its lead breaks.
fn boat_reaches(base: &entity::EntityBase, holder: &HolderView) -> bool {
    holder.holder.id() != base.id
        && leash_distance_to(&base.bounding_box(), holder) <= LEASH_TOO_FAR_DIST
}

/// [`can_be_leashed`] of the stored mob `id`; a boat always is.
fn is_leashable(world: &dyn BlockWorld, id: i32) -> bool {
    if is_boat(world, id) {
        return true;
    }
    world.context_ref().entities.get(id).is_some_and(|entity| {
        matches!(&entity.kind, EntityKind::Mob(mob) if can_be_leashed(world, &entity.base, mob))
    })
}

// =============================================================================================
// Attach, drop, notify
// =============================================================================================

/// `setLeashedTo(holder, synch)`: attaches the mob or boat `id` to `holder` (no leashability
/// check; the item interaction does that) and stops it riding.
pub fn set_leashed_to(world: &mut dyn BlockWorld, id: i32, holder_entity: EntityRef) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    if holder_entity.id() == id
        || !(matches!(entity.kind, EntityKind::Mob(_)) || is_boat(world.as_dyn(), id))
    {
        return false;
    }
    let Some(holder) = holder_of_ref(world.as_dyn(), holder_entity) else {
        return false;
    };
    let mut data = leash_of(world, id).unwrap_or_default();
    let old = data.holder();
    data.set_holder(Some(holder));
    store_leash(world, id, Some(data));
    queue_link(world, id, Some(holder_entity.id()));
    if let Some(old) = old
        && !same_holder(old, holder)
    {
        notify_holder_removed(world, old, UnleashReason::Unknown);
    }
    if world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.vehicle.is_some())
    {
        crate::entity::mount::dismount(world, id);
    }
    true
}

/// The [`Holder`] saved for a resolved holder reference.
fn holder_of_ref(world: &dyn BlockWorld, holder: EntityRef) -> Option<Holder> {
    match holder {
        EntityRef::Stored(id) => {
            let entity = world.context_ref().entities.get(id)?;
            if let EntityKind::Static(stored) = &entity.kind
                && stored.kind() == Some(StaticKind::LeashKnot)
                && let Some(pos) = stored.block_pos()
            {
                return Some(Holder::Knot(pos));
            }
            Some(Holder::Entity(entity.base.uuid))
        }
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| Holder::Entity(player.uuid)),
    }
}

/// Drops the mob `id`'s leash: the holder link clears, the home is cleared, the lead item
/// drops when `drop_lead`, and the old holder is notified. Returns whether a live leash was
/// dropped.
pub fn drop_leash(
    world: &mut dyn BlockWorld,
    id: i32,
    drop_lead: bool,
    reason: UnleashReason,
) -> bool {
    let Some(data) = leash_of(world, id) else {
        return false;
    };
    let Some(holder) = data.holder() else {
        return false;
    };
    let Some(drop_lead) = unleash_allowed(world.as_dyn(), id, reason, drop_lead) else {
        return false;
    };
    store_leash(world, id, None);
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
    {
        mob.mob.home = None;
    }
    if drop_lead
        && let Some(pos) = world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.pos)
    {
        entity::mob::death::spawn_at_location(world, [pos.x, pos.y, pos.z], lead_stack());
    }
    // `dropLeash`: the lead's spawn goes out before the cut link.
    queue_link(world, id, None);
    notify_holder_removed(world, holder, reason);
    true
}

/// Asks `entity.unleash`: `None` when the leash stays, else whether a lead drops.
fn unleash_allowed(
    world: &dyn BlockWorld,
    id: i32,
    reason: UnleashReason,
    drop: bool,
) -> Option<bool> {
    let scope = world.context_ref().hook_scope();
    let event = Unleash {
        entity: EntityRef::Stored(id),
        reason,
        drop,
    };
    match world
        .context_ref()
        .hooks
        .ask(|hooks| hooks.unleash(scope, &event))
    {
        Decision::Allow => Some(drop),
        // Paper ignores a cancel when the holder or the leashed entity is gone.
        Decision::Cancel
            if matches!(
                reason,
                UnleashReason::HolderGone | UnleashReason::LeashedGone
            ) =>
        {
            Some(drop)
        }
        Decision::Cancel => None,
        Decision::Modify(value) => Some(value),
    }
}

/// Asks `entity.leash` before attaching `entity` to `holder` (`player` is the one doing it,
/// when known).
fn leash_allowed(
    world: &dyn BlockWorld,
    player: Option<PlayerRef>,
    entity: i32,
    holder: EntityRef,
    main_hand: bool,
) -> bool {
    let Some(player) = player else {
        return true;
    };
    let scope = world.context_ref().hook_scope();
    let event = Leash {
        player,
        entity: EntityRef::Stored(entity),
        holder,
        main_hand,
    };
    !world
        .context_ref()
        .hooks
        .ask(|hooks| hooks.leash(scope, &event))
        .is_cancelled()
}

/// The hook player reference of a player entity reference.
fn player_ref_of(world: &dyn BlockWorld, player: EntityRef) -> Option<PlayerRef> {
    match player {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == id)
            .map(|facts| PlayerRef {
                entity_id: id,
                uuid: facts.uuid,
            }),
        EntityRef::Stored(_) => None,
    }
}

/// The hook player reference of a player UUID.
fn player_ref_of_uuid(world: &dyn BlockWorld, uuid: u128) -> Option<PlayerRef> {
    world
        .players()
        .iter()
        .find(|facts| facts.uuid == uuid)
        .map(|facts| PlayerRef {
            entity_id: facts.entity_id,
            uuid,
        })
}

/// Paper's `dropLeash` before a cross-dimension copy: when the holder resolves in this
/// level, the lead drops at the entity here and the link clears, so the copy arrives
/// unleashed; an unresolved holder is kept on the copy (the destination resolves it, or
/// the tick timeout drops it). Returns whether a lead dropped.
pub fn drop_leash_at_dimension_change(world: &mut dyn BlockWorld, id: i32) -> bool {
    let Some(holder) = leash_of(world, id).and_then(|data| data.holder()) else {
        return false;
    };
    if resolve_holder(world.as_dyn(), holder).is_none() {
        return false;
    }
    drop_leash(world, id, true, UnleashReason::Unknown)
}

/// `removeLeash` of a mob that leaves the level: its own leash clears without a lead drop and
/// its holder is notified (a knot with nothing left is discarded).
pub fn leashed_removed(world: &mut dyn BlockWorld, id: i32) {
    let Some(holder) = leash_of(world, id).and_then(|data| data.holder()) else {
        return;
    };
    store_leash(world, id, None);
    queue_link(world, id, None);
    notify_holder_removed(world, holder, UnleashReason::LeashedGone);
}

/// A holder that left the level for good: every leash it held drops its lead (the Paper
/// `HOLDER_GONE` path). Unloads keep the identity, so only destroying removals call this.
pub fn holder_removed(world: &mut dyn BlockWorld, id: i32) {
    let Some(holder) = world
        .context_ref()
        .entities
        .get(id)
        .map(|entity| entity.base.uuid)
    else {
        return;
    };
    for held in leashables_held_by(world.as_dyn(), Holder::Entity(holder)) {
        drop_leash(world, held, true, UnleashReason::HolderGone);
    }
}

/// `notifyLeasheeRemoved` of the holder: a knot with no leashable left is discarded.
fn notify_holder_removed(world: &mut dyn BlockWorld, holder: Holder, _reason: UnleashReason) {
    let Holder::Knot(pos) = holder else {
        return;
    };
    let Some(knot) = find_knot(world.as_dyn(), pos) else {
        return;
    };
    if leashables_held_by(world.as_dyn(), Holder::Knot(pos)).is_empty() {
        remove_entity(world, knot, RemovalReason::Discarded);
    }
}

/// The leashable mob ids whose saved holder is `holder` (a spatial query within 32 blocks,
/// like vanilla's `leashableInArea`, never a full-store scan).
pub fn leashables_held_by(world: &dyn BlockWorld, holder: Holder) -> Vec<i32> {
    // A knot names its block even when its record is gone; an entity is looked up.
    let centre = match holder {
        Holder::Knot(pos) => Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ),
        Holder::Entity(_) => match resolve_holder(world, holder) {
            Some(view) => view.pos,
            None => return Vec::new(),
        },
    };
    leashables_in_area(world, centre, holder)
}

/// The leashable entity ids within 32 blocks of `centre` whose saved holder is `holder`.
fn leashables_in_area(world: &dyn BlockWorld, centre: Vec3, holder: Holder) -> Vec<i32> {
    let around = [
        centre.x - 32.0,
        centre.y - 32.0,
        centre.z - 32.0,
        centre.x + 32.0,
        centre.y + 32.0,
        centre.z + 32.0,
    ];
    world.context_ref().entities.entities_in(&around, |entity| {
        saved_holder_of(entity).is_some_and(|saved| same_holder(saved, holder))
    })
}

/// Whether two stored holders name the same holder.
fn same_holder(a: Holder, b: Holder) -> bool {
    match (a, b) {
        (Holder::Entity(a), Holder::Entity(b)) => a == b,
        (Holder::Knot(a), Holder::Knot(b)) => a == b,
        _ => false,
    }
}

// =============================================================================================
// The tick
// =============================================================================================

/// The leash part of the leashable entity `id`'s base tick (see the module documentation);
/// `ai` is a mob's, `None` for a vehicle.
pub fn tick(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    mut ai: Option<&mut MobAi>,
) {
    let holder = {
        let Some(holder) = leash_of(world.as_dyn(), id).and_then(|data| data.holder()) else {
            return;
        };
        holder
    };

    // A knot holder: restore it on its fence when it is missing (vanilla's delayed restore),
    // and drop what it holds when its fence is gone or the live knot was removed. An entity
    // holder keeps its identity and relinks when it loads.
    if let Holder::Knot(pos) = holder {
        if !world.is_loaded(pos) {
            return;
        }
        if !is_fence(world.as_dyn(), pos) {
            // The knot's block is gone: every mob held by it drops its lead, the knot goes.
            for held in leashables_held_by(world.as_dyn(), holder) {
                drop_leash(world, held, true, UnleashReason::HolderGone);
            }
            if let Some(knot) = find_knot(world.as_dyn(), pos) {
                remove_entity(world, knot, RemovalReason::Discarded);
            }
            return;
        }
        match find_knot(world.as_dyn(), pos) {
            Some(knot) => restore_knot_link(world, id, knot),

            // A live knot that was removed frees its mobs; a saved one is restored.
            None if holder_resolved(world.as_dyn(), id) => {
                for held in leashables_held_by(world.as_dyn(), holder) {
                    drop_leash(world, held, true, UnleashReason::HolderGone);
                }
                return;
            }
            None => {
                if let Some(knot) = get_or_create_knot(world, pos) {
                    restore_knot_link(world, id, knot);
                }
            }
        }
    }

    // A holder that left its level for good, or a spectator one, wherever it was: the leash
    // is cut here, before an entity of the same UUID can be taken for the holder again.
    if leash_of(world.as_dyn(), id).is_some_and(|data| data.is_holder_lost()) {
        cut_holder_gone(world, id);
        return;
    }

    let Some(mut view) = resolve_holder(world.as_dyn(), holder) else {
        // Identity kept while the holder is unloaded; once the mob's tick count passes 100
        // the saved link times out (vanilla's `restoreLeashFromSave`): the lead drops here
        // and the link clears.
        let timed_out = !holder_resolved(world.as_dyn(), id)
            && world
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|entity| entity.base.tick_count > 100);
        if timed_out {
            drop_leash(world, id, true, UnleashReason::HolderGone);
        }
        return;
    };
    // A player's yaw is not in the level facts; the port knows it.
    if let EntityRef::Player(player_id) = view.holder
        && let Some(living) = players.living(player_id)
    {
        view.yaw = living.yaw;
    }
    mark_resolved(world, id);
    // `canInteractWithLevel` of both ends: a dying leashed mob drops its lead too.
    if !view.alive || !leashee_alive(world.as_dyn(), id) {
        cut_holder_gone(world, id);
        return;
    }

    let (leashee_box, width) = {
        let Some(entity) = world.context_ref().entities.get(id) else {
            return;
        };
        (entity.base.bounding_box(), entity.base.width)
    };
    let Some(mut data) = leash_of(world, id) else {
        return;
    };
    let distance = leash_distance_to(&leashee_box, &view);
    when_leashed_to(world, id, &view);

    let elastic = elastic_distance_of(world.as_dyn(), id);
    let snap = snap_distance_of(world.as_dyn(), id);
    if distance > snap {
        play_sound_at(world, "minecraft:item.lead.break", view.pos);
        drop_leash(world, id, true, UnleashReason::Distance);
        if let Some(ai) = ai.as_deref_mut() {
            ai.goals.disable_flag(MOVE);
        }
        return;
    }
    if distance > elastic - f64::from(view.width) - f64::from(width)
        && check_elastic(world, id, &view, &mut data)
    {
        on_elastic_pull(world, players, id, ai.as_deref_mut());
    } else {
        close_range(world, players, id, &view, ai);
    }
    apply_angular_turn(world, id, &mut data);
}

/// The mob's elastic distance (its own, or the constant).
fn elastic_distance_of(world: &dyn BlockWorld, id: i32) -> f64 {
    entity_mob(world, id).map_or(LEASH_ELASTIC_DIST, elastic_distance)
}

/// The mob's snap distance.
fn snap_distance_of(world: &dyn BlockWorld, id: i32) -> f64 {
    entity_mob(world, id).map_or(LEASH_TOO_FAR_DIST, snap_distance)
}

/// The stored mob `id`, `None` when it is not a mob.
fn entity_mob(world: &dyn BlockWorld, id: i32) -> Option<&entity::mob::Mob> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Mob(mob) => Some(mob),
        _ => None,
    }
}

/// Whether the stored mob `id` is alive (in the store, not removed, health above 0).
fn mob_alive(world: &dyn BlockWorld, id: i32) -> bool {
    entity_mob(world, id).is_some_and(|mob| mob.living.health > 0.0)
}

/// Whether the leashed entity `id` is alive: a mob needs health above 0, a vehicle only its
/// record (`canInteractWithLevel`).
fn leashee_alive(world: &dyn BlockWorld, id: i32) -> bool {
    match world
        .context_ref()
        .entities
        .get(id)
        .map(|entity| &entity.kind)
    {
        Some(EntityKind::Mob(mob)) => mob.living.health > 0.0,
        Some(EntityKind::Vehicle(_)) => true,
        _ => false,
    }
}

/// Whether the species is a `PathfinderMob`: only those set a home and walk after the
/// holder of their lead.
fn is_pathfinder_mob(species: &entity::mob::species::Species) -> bool {
    use entity::mob::species::Species;
    !matches!(
        species,
        Species::Ghast(_) | Species::Phantom(_) | Species::Bat(_) | Species::EnderDragon(_)
    )
}

/// `whenLeashedTo` (PathfinderMob): the home becomes the holder's block, its radius one
/// less than the whole blocks of the elastic distance (5, and 9 for a happy ghast).
fn when_leashed_to(world: &mut dyn BlockWorld, id: i32, holder: &HolderView) {
    let block = holder.block;
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
        && is_pathfinder_mob(&mob.species)
    {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's int cast")]
        let radius = elastic_distance(mob) as i32 - 1;
        mob.mob.home = Some((block, radius));
    }
    // M11d HG: `notifyLeashHolder` of the happy ghast, which asks the leashed entity: one with
    // four attachment points sets its leash-holder flag for five ticks.
    if holder.quad_holder
        && supports_quad_leash(world.as_dyn(), id)
        && let crate::entity::EntityRef::Stored(holder_id) = holder.holder
        && let Some(entity) = world.context().entities.get_mut(holder_id)
        && let EntityKind::Mob(mob) = &mut entity.kind
    {
        crate::entity::mob::kinds::happy_ghast::notify_leash_holder(mob, true);
    }
}

/// `closeRangeLeashBehaviour` of a `PathfinderMob`: MOVE enabled, navigation to within 2
/// blocks of the holder at speed 1 (llamas at 2). Allays and happy ghasts do not follow.
fn close_range(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    holder: &HolderView,
    ai: Option<&mut MobAi>,
) {
    let Some(ai) = ai else {
        return;
    };
    // `shouldStayCloseToLeashHolder() && !isPanicking()`: a panicking mob is not steered.
    if crate::entity::ai::goal::animal::is_panicking(ai) {
        return;
    }
    if entity_mob(world.as_dyn(), id).is_some_and(|mob| !is_pathfinder_mob(&mob.species)) {
        return;
    }
    // `shouldStayCloseToLeashHolder` and `followLeashSpeed` of the species.
    let speed = match entity_mob(world.as_dyn(), id).map(|mob| &mob.species) {
        Some(
            entity::mob::species::Species::Allay(_) | entity::mob::species::Species::HappyGhast(_),
        ) => return,
        Some(
            entity::mob::species::Species::Llama(_) | entity::mob::species::Species::TraderLlama(_),
        ) => 2.0,
        _ => 1.0,
    };
    ai.goals.enable_flag(MOVE);
    let Some(pos) = world.context_ref().entities.get(id).map(|e| e.base.pos) else {
        return;
    };
    let distance = length(sub(holder.pos, pos));
    let delta = scale(
        normalize(sub(holder.pos, pos)),
        f64::max(distance - 2.0, 0.0),
    );
    let destination = add(pos, delta);
    let mut cx = crate::entity::mob::MobCtx { world, players, id };
    ai.navigation
        .move_to_pos(&mut cx, destination.x, destination.y, destination.z, speed);
}

/// `checkElasticInteractions`: the spring's force and torque applied to the mob. Returns
/// whether any attachment pair yielded a wrench.
fn check_elastic(
    world: &mut dyn BlockWorld,
    id: i32,
    holder: &HolderView,
    data: &mut LeashData,
) -> bool {
    let slack = elastic_distance_of(world.as_dyn(), id);
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let base = &entity.base;
    let current_movement = crate::entity::riding::known_movement(world.as_dyn(), id);
    let entity_y_rot = base.yaw * DEG_TO_RAD;
    let entity_dimensions = Vec3::new(
        f64::from(base.width),
        f64::from(base.height),
        f64::from(base.width),
    );
    let holder_y_rot = holder.yaw * DEG_TO_RAD;
    let holder_dimensions = Vec3::new(
        f64::from(holder.width),
        f64::from(holder.height),
        f64::from(holder.width),
    );
    // Quad leashing: a quad-capable pair uses the four shared points, a quarter each.
    let quad = holder.quad_holder && supports_quad_leash(world.as_dyn(), id);
    let points: &[Vec3] = if quad {
        &SHARED_QUAD_ATTACHMENT_POINTS
    } else {
        &[ENTITY_ATTACHMENT_POINT]
    };
    let leasher_points: &[Vec3] = if quad {
        &SHARED_QUAD_ATTACHMENT_POINTS
    } else {
        &[LEASHER_ATTACHMENT_POINT]
    };
    let mut force = Vec3::ZERO;
    let mut torque = 0.0;
    let mut any = false;
    for (entity_point, leasher_point) in points.iter().zip(leasher_points) {
        let entity_attach_vector = y_rot(multiply(*entity_point, entity_dimensions), -entity_y_rot);
        let entity_attach_pos = add(base.pos, entity_attach_vector);
        let leasher_attach_vector =
            y_rot(multiply(*leasher_point, holder_dimensions), -holder_y_rot);
        let leasher_attach_pos = add(holder.pos, leasher_attach_vector);
        if let Some((wrench_force, wrench_torque)) = dampened_spring(
            leasher_attach_pos,
            entity_attach_pos,
            slack,
            current_movement,
            entity_attach_vector,
        ) {
            force = add(force, wrench_force);
            torque += wrench_torque;
            any = true;
        }
    }
    if !any {
        return false;
    }
    let scale_factor = if quad { 0.25 } else { 1.0 };
    force = scale(force, scale_factor);
    torque *= scale_factor;
    data.add_angular_momentum(TORSIONAL_ELASTICITY * torque);
    let holder_movement = if holder.no_ai {
        Vec3::ZERO
    } else {
        holder.motion
    };
    let relative = sub(holder_movement, current_movement);
    let added = add(
        multiply(force, AXIS_SPECIFIC_ELASTICITY),
        scale(relative, STIFFNESS),
    );
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.motion = add(entity.base.motion, added);
    }
    true
}

/// `computeDampenedSpringInteraction`: the spring pull and twist of one attachment pair,
/// `None` when the pair sits inside the free length. The twist is worked out on the whole
/// pull before any dampening is applied to it.
fn dampened_spring(
    holder_point: Vec3,
    creature_point: Vec3,
    free_length: f64,
    creature_motion: Vec3,
    centre_offset: Vec3,
) -> Option<(Vec3, f64)> {
    let span = length(sub(creature_point, holder_point));
    if span < free_length {
        None
    } else {
        let mut pull = scale(
            normalize(sub(holder_point, creature_point)),
            span - free_length,
        );
        // Twist of the whole pull about the centre: the cross terms in `z` and `x`.
        let twist = centre_offset.z * pull.x - centre_offset.x * pull.z;
        if dot(creature_motion, pull) >= 0.0 {
            // Motion along the pull loses the dampened share (0.7 of it in float,
            // widened to double after the complement), keeping the rest.
            pull = scale(pull, f64::from(1.0_f32 - 0.7_f32));
        }
        Some((pull, twist))
    }
}

/// `isLeashed`: the lead has a holder that was found at least once. A saved holder still to
/// be restored does not count.
pub fn is_leashed(mob: &entity::mob::Mob) -> bool {
    mob.mob
        .leash
        .as_ref()
        .is_some_and(|data| data.is_resolved() && data.holder().is_some())
}

/// `onElasticLeashPull`: the fall distance is limited for every leashed entity, then the
/// species react: the horse family (camels and llamas with it) stops eating, a sitting
/// camel stands up when it is not between poses and has room, and a happy ghast gives up
/// its flight target.
fn on_elastic_pull(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    ai: Option<&mut MobAi>,
) {
    check_fall_distance_accumulation(world, id);
    let Some(mob) = entity_mob(world.as_dyn(), id) else {
        return;
    };
    if matches!(mob.species, entity::mob::species::Species::HappyGhast(_))
        && let Some(ai) = ai
    {
        ai.moves.set_wait();
    }
    let mut cx = crate::entity::mob::MobCtx { world, players, id };
    entity::mob::kinds::abstract_horse::stop_eating(&mut cx);
    entity::mob::kinds::camel::on_elastic_pull(&mut cx);
}

/// `checkFallDistanceAccumulation`.
fn check_fall_distance_accumulation(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    if entity.base.motion.y > -0.5 && entity.base.fall_distance > 1.0 {
        entity.base.fall_distance = 1.0;
    }
}

/// The yaw turn and the angular friction of the leash tick: `yRot -= angularMomentum`, then
/// `angularMomentum *= angularFriction`.
fn apply_angular_turn(world: &mut dyn BlockWorld, id: i32, data: &mut LeashData) {
    let friction = angular_friction(world.as_dyn(), id);
    {
        let Some(entity) = world.context().entities.get_mut(id) else {
            return;
        };
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
        let turned = (f64::from(entity.base.yaw) - data.angular_momentum()) as f32;
        entity.base.yaw = turned;
    }
    data.dampen_angular_momentum(friction);
    store_leash(world, id, Some(data.clone()));
}

/// `angularFriction`: the block friction below × 0.91 on the ground, 0.8 in liquid, 0.91 in
/// the air.
fn angular_friction(world: &dyn BlockWorld, id: i32) -> f64 {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return 0.91;
    };
    if entity.base.on_ground {
        let pos = entity.base.pos;
        let below = BlockPos::new(floor(pos.x), floor(pos.y - 0.500_001), floor(pos.z));
        // `getFriction() * 0.91F` is a float product, then widened to double.
        f64::from(crate::entity::physics::support::friction(world.state(below)) * 0.91)
    } else if entity.base.physics.in_water || in_lava(world, id) {
        f64::from(0.8_f32)
    } else {
        f64::from(0.91_f32)
    }
}

/// Whether the mob stands in lava.
pub(crate) fn in_lava(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let pos = entity.base.block_pos();
    crate::blocks::families::state::name(world.state(pos)) == "minecraft:lava"
}

/// Whether the block at `pos` is a fence (a lead can tie to it).
pub fn is_fence(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::blocks::families::state::in_static_tag(world.state(pos), "minecraft:fences")
}

/// Posts `event` at `pos` as `player`'s doing, with the spectator and sneaking facts
/// listeners filter on.
pub(super) fn post_by_player(
    world: &mut dyn BlockWorld,
    event: GameEvent,
    pos: Vec3,
    player: EntityRef,
) {
    let mut context = GameEventContext::of(player);
    if let Some(facts) = world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player.id())
    {
        context.source_flags.spectator = facts.spectator;
        context.source_flags.stepping_carefully = facts.sneaking;
    }
    world.post_game_event(event, pos, &context);
}

/// Plays a sound at `pos` for everyone.
fn play_sound_at(world: &mut dyn BlockWorld, sound: &str, pos: Vec3) {
    let Some(sound) = entity::mob::sounds::sound_id(sound) else {
        return;
    };
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::Sound {
            sound,
            source: SoundSource::Neutral,
            pos: [pos.x, pos.y, pos.z],
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

// =============================================================================================
// The lead item
// =============================================================================================

/// `LeadItem.bindPlayerMobs`: attaches every leashable within 32 blocks held by the player to
/// the knot at `pos` (created when missing); when one attached it plays the placement sound
/// and posts `block_attach` at the fence centre. Returns whether one attached.
pub fn bind_player_mobs(world: &mut dyn BlockWorld, player_uuid: u128, pos: BlockPos) -> bool {
    let centre = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let held = leashables_in_area(world.as_dyn(), centre, Holder::Entity(player_uuid));
    if held.is_empty() {
        return false;
    }
    let existing = find_knot(world.as_dyn(), pos);
    let Some(knot) = existing.or_else(|| get_or_create_knot(world, pos)) else {
        return false;
    };
    let player_ref = player_ref_of_uuid(world.as_dyn(), player_uuid);
    let mut any = false;
    for mob in held {
        let Some(view) = resolve_holder(world.as_dyn(), Holder::Knot(pos)) else {
            continue;
        };
        if can_have_leash_attached_to(world.as_dyn(), mob, &view)
            && leash_allowed(
                world.as_dyn(),
                player_ref,
                mob,
                EntityRef::Stored(knot),
                true,
            )
        {
            set_leashed_to(world, mob, EntityRef::Stored(knot));
            any = true;
        }
    }
    if any {
        // `playPlacementSound`: at the knot, 0.375 above the block.
        let knot_pos = Vec3::new(centre.x, f64::from(pos.y) + 0.375, centre.z);
        play_sound_at(world, "minecraft:item.lead.tied", knot_pos);
        let context = player_ref.map_or_else(GameEventContext::default, |player| {
            GameEventContext::of(EntityRef::Player(player.entity_id))
        });
        world.post_game_event(GameEvent::BLOCK_ATTACH, centre, &context);
    } else if existing.is_none() {
        remove_entity(world, knot, RemovalReason::Discarded);
    }
    any
}

/// What a leash interaction did to the hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeashOutcome {
    /// The interaction result.
    pub result: crate::interaction::use_on::InteractionResult,
    /// A lead was tied: the hand uses one item.
    pub tied: bool,
    /// Shears cut a leash: the hand's shears take one damage.
    pub shears: bool,
}

impl LeashOutcome {
    /// An outcome of `result` that leaves the hand alone.
    const fn plain(result: crate::interaction::use_on::InteractionResult) -> Self {
        Self {
            result,
            tied: false,
            shears: false,
        }
    }
}

/// Moves the leashes of the mobs the player holds nearby to the mob `id`, posting
/// `entity_action` at its block when one moved. Returns whether one did.
fn tie_held_mobs(
    world: &mut dyn BlockWorld,
    id: i32,
    player: EntityRef,
    player_uuid: u128,
    main_hand: bool,
) -> bool {
    let player_ref = player_ref_of(world.as_dyn(), player);
    let Some(pos) = position(world.as_dyn(), id) else {
        return false;
    };
    let mut any = false;
    for mob in leashables_in_area(world.as_dyn(), pos, Holder::Entity(player_uuid)) {
        let Some(view) = stored_view(world.as_dyn(), id) else {
            continue;
        };
        if can_have_leash_attached_to(world.as_dyn(), mob, &view)
            && leash_allowed(
                world.as_dyn(),
                player_ref,
                mob,
                EntityRef::Stored(id),
                main_hand,
            )
        {
            set_leashed_to(world, mob, EntityRef::Stored(id));
            any = true;
        }
    }
    if any {
        if let Some(block) = world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.block_pos())
        {
            post_by_player(world, GameEvent::ENTITY_ACTION, block_center(block), player);
        }
        play_sound_at(world, "minecraft:item.lead.tied", pos);
    }
    any
}

/// The leash part of a player's interaction with the mob `id` (`Entity.interact`): attaching,
/// detaching or moving mobs. `sneaking` is the secondary use; `stack` is the hand's item.
/// Returns the outcome, or `None` when the leash rules did not take it.
pub fn interact(
    world: &mut dyn BlockWorld,
    id: i32,
    player: EntityRef,
    player_uuid: u128,
    sneaking: bool,
    main_hand: bool,
    stack: &ItemStack,
) -> Option<LeashOutcome> {
    use crate::interaction::use_on::{InteractionResult, SwingSource};

    let player_ref = player_ref_of(world.as_dyn(), player);

    // `player.isSecondaryUseActive()` and a leashable, alive, adult mob, or a boat: attach
    // what the player holds to it.
    if sneaking
        && is_leashable(world.as_dyn(), id)
        && (mob_alive(world.as_dyn(), id) || is_boat(world.as_dyn(), id))
        && !is_baby(world.as_dyn(), id)
        && tie_held_mobs(world, id, player, player_uuid, main_hand)
    {
        return Some(LeashOutcome::plain(InteractionResult::SuccessWithoutItem(
            SwingSource::Server,
        )));
    }

    let item = stack.item().name();
    if item == "minecraft:shears" && cut_by_hand(world, id, player) {
        return Some(LeashOutcome {
            result: InteractionResult::Success(SwingSource::Client),
            tied: false,
            shears: true,
        });
    }

    // The player holds this mob's leash: take it off (creative: no drop).
    let held_by_player = leash_of(world, id)
        .and_then(|data| data.holder())
        .is_some_and(|holder| same_holder(holder, Holder::Entity(player_uuid)));
    if held_by_player {
        let creative = is_creative_player(world.as_dyn(), player);
        if !drop_leash(world, id, !creative, UnleashReason::PlayerUnleash) {
            return Some(LeashOutcome::plain(InteractionResult::Pass));
        }
        if let Some(pos) = position(world.as_dyn(), id) {
            post_by_player(world, GameEvent::ENTITY_INTERACT, pos, player);
            play_sound_at(world, "minecraft:item.lead.untied", pos);
        }
        return Some(LeashOutcome::plain(InteractionResult::SuccessWithoutItem(
            SwingSource::Server,
        )));
    }

    if item != "minecraft:lead" {
        return None;
    }
    // A lead on a mob held by a player does nothing (the holder must not be a player).
    let holder_is_player = leash_of(world, id)
        .and_then(|data| data.holder())
        .and_then(Holder::entity)
        .is_some_and(|uuid| world.players().iter().any(|p| p.uuid == uuid));
    if holder_is_player {
        return Some(LeashOutcome::plain(InteractionResult::Pass));
    }
    let Some(player_view) = world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player.id())
        .map(|facts| player_view(world.as_dyn(), facts))
    else {
        return Some(LeashOutcome::plain(InteractionResult::Pass));
    };
    if !can_have_leash_attached_to(world.as_dyn(), id, &player_view) {
        return Some(LeashOutcome::plain(InteractionResult::Pass));
    }
    if leash_of(world, id).is_some_and(|data| data.holder().is_some())
        && !drop_leash(world, id, true, UnleashReason::Unknown)
    {
        return Some(LeashOutcome::plain(InteractionResult::Pass));
    }
    if !leash_allowed(world.as_dyn(), player_ref, id, player, main_hand) {
        return Some(LeashOutcome::plain(InteractionResult::Pass));
    }
    set_leashed_to(world, id, player);
    if let Some(pos) = position(world.as_dyn(), id) {
        play_sound_at(world, "minecraft:item.lead.tied", pos);
    }
    Some(LeashOutcome {
        result: InteractionResult::Success(SwingSource::Server),
        tied: true,
        shears: false,
    })
}

/// A knot's use by a player (`LeashFenceKnotEntity.interact`): attaches the player's mobs to
/// the knot, or (not sneaking) moves the knot's mobs back to the player. Returns whether
/// something moved.
pub fn interact_knot(
    world: &mut dyn BlockWorld,
    knot: i32,
    player: EntityRef,
    sneaking: bool,
    main_hand: bool,
) -> bool {
    let Some(holder) = holder_of_ref(world.as_dyn(), EntityRef::Stored(knot)) else {
        return false;
    };
    let Some(player_uuid) = world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player.id())
        .map(|facts| facts.uuid)
    else {
        return false;
    };
    let player_ref = player_ref_of(world.as_dyn(), player);
    // Read before the transfers: releasing the knot's last mob discards the knot record,
    // but the post and the sound still happen at where it stood (vanilla keeps the
    // entity object).
    let knot_position = position(world.as_dyn(), knot);
    let mut attached = false;
    for mob in leashables_in_area(
        world.as_dyn(),
        knot_position.unwrap_or(Vec3::ZERO),
        Holder::Entity(player_uuid),
    ) {
        let Some(view) = stored_view(world.as_dyn(), knot) else {
            continue;
        };
        if can_have_leash_attached_to(world.as_dyn(), mob, &view)
            && leash_allowed(
                world.as_dyn(),
                player_ref,
                mob,
                EntityRef::Stored(knot),
                main_hand,
            )
        {
            set_leashed_to(world, mob, EntityRef::Stored(knot));
            attached = true;
        }
    }
    let mut dropped = false;
    if !attached && !sneaking {
        let Some(player_view) = world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player.id())
            .map(|facts| player_view(world.as_dyn(), facts))
        else {
            return false;
        };
        for mob in leashables_held_by(world.as_dyn(), holder) {
            if can_have_leash_attached_to(world.as_dyn(), mob, &player_view)
                && leash_allowed(world.as_dyn(), player_ref, mob, player, main_hand)
            {
                set_leashed_to(world, mob, player);
                dropped = true;
            }
        }
    }
    if (attached || dropped)
        && let Some(pos) = knot_position
    {
        // `LeashFenceKnotEntity.interact`: `block_attach` at the knot with the player as
        // the source (attach and release alike), then the tied sound.
        world.post_game_event(
            crate::world::game_event::GameEvent::BLOCK_ATTACH,
            pos,
            &crate::world::game_event::GameEventContext::of(player),
        );
        play_sound_at(world, "minecraft:item.lead.tied", pos);
    }
    attached || dropped
}

/// The position of the stored entity `id`.
fn position(world: &dyn BlockWorld, id: i32) -> Option<Vec3> {
    world.context_ref().entities.get(id).map(|e| e.base.pos)
}

/// Whether the stored mob `id` is a baby.
fn is_baby(world: &dyn BlockWorld, id: i32) -> bool {
    entity_mob(world, id).is_some_and(entity::mob::Mob::is_baby)
}

/// Whether the player reference is a creative player (`hasInfiniteMaterials`).
fn is_creative_player(world: &dyn BlockWorld, player: EntityRef) -> bool {
    match player {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == id)
            .is_some_and(|facts| facts.game_mode == plank_types::GameMode::Creative),
        EntityRef::Stored(_) => false,
    }
}

/// `dropAllLeashConnections`: cuts the mob's own leash and the ones it holds. Returns whether
/// one was cut.
fn cut_all(world: &mut dyn BlockWorld, id: i32) -> bool {
    let uuid = world
        .context_ref()
        .entities
        .get(id)
        .map_or(0, |entity| entity.base.uuid);
    let held = leashables_held_by(world.as_dyn(), Holder::Entity(uuid));
    let mut cut = !held.is_empty();
    for mob in held {
        drop_leash(world, mob, true, UnleashReason::Unknown);
    }
    if leash_of(world, id).is_some_and(|data| data.holder().is_some()) {
        drop_leash(world, id, true, UnleashReason::Unknown);
        cut = true;
    }
    cut
}

/// A player's shears on the entity `id` (`Entity.shearOffAllLeashConnections`): cuts what it
/// holds and its own lead. A boat or knot also snips and posts `shear`. Whether one was cut.
fn cut_by_hand(world: &mut dyn BlockWorld, id: i32, player: EntityRef) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let (pos, block_pos) = (entity.base.pos, entity.base.block_pos());
    let knot = match &entity.kind {
        EntityKind::Static(stored) if stored.kind() == Some(StaticKind::LeashKnot) => {
            stored.block_pos()
        }
        _ => None,
    };
    let announced = knot.is_some() || is_boat(world.as_dyn(), id);
    let mut cut = cut_all(world, id);
    // A knot holds by its block, not by its uuid.
    if let Some(knot) = knot {
        for held in leashables_held_by(world.as_dyn(), Holder::Knot(knot)) {
            cut |= drop_leash(world, held, true, UnleashReason::Unknown);
        }
    }
    if cut && announced {
        play_snip(world, block_pos, SoundSource::Players);
        post_by_player(world, GameEvent::SHEAR, pos, player);
    }
    cut
}

/// A player's shears on the fence knot `knot` (`LeashFenceKnotEntity.interact`, which tries
/// them before moving leads). Whether one was cut.
pub fn shear_knot(world: &mut dyn BlockWorld, knot: i32, player: EntityRef) -> bool {
    cut_by_hand(world, knot, player)
}

/// A boat that is destroyed (`AbstractBoat.remove`): a live lead drops as an item, whatever
/// the drop rules say, and what the boat held itself is let go at its next leash tick.
pub fn destroyed_boat(world: &mut dyn BlockWorld, id: i32) {
    if leash_of(world.as_dyn(), id).is_some_and(|data| data.is_resolved()) {
        drop_leash(world, id, true, UnleashReason::LeashedGone);
    }
    let Some(uuid) = world
        .context_ref()
        .entities
        .get(id)
        .map(|entity| entity.base.uuid)
    else {
        return;
    };
    holders_gone(
        &mut world.context().entities,
        &HashSet::<u128>::from_iter([uuid]),
    );
}

/// `Entity.shearOffAllLeashConnections(null)` for the stored entity `id` (a
/// dispenser's shears): every leash it holds and its own leash drop their leads;
/// on a cut, the `item.shears.snip` sound plays at its block position in its own
/// sound source and the `SHEAR` game event posts at it. Whether one was cut.
pub fn shear_off_all_leash_connections(world: &mut dyn BlockWorld, id: i32) -> bool {
    let (pos, block_pos, source) = {
        let Some(entity) = world.context_ref().entities.get(id) else {
            return false;
        };
        let source = match &entity.kind {
            EntityKind::Mob(mob) => mob.sound_source(),
            _ => SoundSource::Neutral,
        };
        (entity.base.pos, entity.base.block_pos(), source)
    };
    let mut cut = cut_all(world, id);
    // A leash knot holds by its block, not by its uuid.
    let knot_pos = world.context_ref().entities.get(id).and_then(|entity| {
        let EntityKind::Static(stored) = &entity.kind else {
            return None;
        };
        (stored.kind() == Some(StaticKind::LeashKnot))
            .then(|| stored.block_pos())
            .flatten()
    });
    if let Some(knot_pos) = knot_pos {
        let held = leashables_held_by(world.as_dyn(), Holder::Knot(knot_pos));
        cut |= !held.is_empty();
        for mob in held {
            drop_leash(world, mob, true, UnleashReason::Unknown);
        }
    }
    if !cut {
        return false;
    }
    play_snip(world, block_pos, source);
    world.post_game_event(
        GameEvent::SHEAR,
        pos,
        &GameEventContext::of(EntityRef::Stored(id)),
    );
    true
}

/// [`shear_off_all_leash_connections`] for a player holder (a dispenser's shears
/// in front of a player): every mob leashed to the player drops its lead. The
/// snip plays at the player's feet in the neutral source.
pub fn shear_off_player_leash_connections(
    world: &mut dyn BlockWorld,
    player: i32,
    uuid: u128,
    pos: Vec3,
) -> bool {
    if !cut_held_by_player(world, uuid) {
        return false;
    }
    let block_pos = crate::entity::ai::goal::target::block_of(pos);
    play_snip(world, block_pos, SoundSource::Neutral);
    post_player_shear(world, player, pos);
    true
}

/// `Entity.dropAllLeashConnections` of a player: every mob leashed to the player drops its
/// lead, and `shear` posts at the player. Whether one was cut; the caller plays its sound.
pub fn drop_player_leash_connections(
    world: &mut dyn BlockWorld,
    player: i32,
    uuid: u128,
    pos: Vec3,
) -> bool {
    let cut = cut_held_by_player(world, uuid);
    if cut {
        post_player_shear(world, player, pos);
    }
    cut
}

fn cut_held_by_player(world: &mut dyn BlockWorld, uuid: u128) -> bool {
    let mut cut = false;
    for mob in leashables_held_by(world.as_dyn(), Holder::Entity(uuid)) {
        cut |= drop_leash(world, mob, true, UnleashReason::Unknown);
    }
    cut
}

fn post_player_shear(world: &mut dyn BlockWorld, player: i32, pos: Vec3) {
    world.post_game_event(
        GameEvent::SHEAR,
        pos,
        &GameEventContext::of(EntityRef::Player(player)),
    );
}

/// `level.playSound(null, blockPosition, SHEARS_SNIP, source)` at the centre of
/// `block_pos`.
fn play_snip(world: &mut dyn BlockWorld, block_pos: BlockPos, source: SoundSource) {
    let Some(sound) = entity::mob::sounds::sound_id("minecraft:item.shears.snip") else {
        return;
    };
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::Sound {
            sound,
            source,
            pos: [
                f64::from(block_pos.x) + 0.5,
                f64::from(block_pos.y) + 0.5,
                f64::from(block_pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

#[cfg(test)]
mod digest;
#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;
    use rustc_hash::FxHashSet;

    use super::*;
    use crate::entity::{EntityBase, EntityKind};
    use crate::world::memory::MemoryWorld;

    const FLOOR: i32 = 63;

    fn stone() -> u16 {
        default_state("minecraft:stone").unwrap()
    }

    fn fence() -> u16 {
        default_state("minecraft:oak_fence").unwrap()
    }

    /// A flat stone world over x -2..20, z -2..4.
    fn flat() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in -2..20 {
            for z in -2..4 {
                world.put(BlockPos::new(x, FLOOR, z), stone());
            }
        }
        world
    }

    fn spawn(world: &mut MemoryWorld, name: &str, x: f64, z: f64) -> i32 {
        world.add_mob(name, Vec3::new(x, 64.0, z))
    }

    fn with_mob(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut entity::mob::Mob)) {
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        f(mob);
    }

    fn base(world: &MemoryWorld, id: i32) -> &EntityBase {
        &world.context_ref().entities.get(id).unwrap().base
    }

    /// Teleports a stored entity (its index entry follows).
    fn relocate(world: &mut MemoryWorld, id: i32, pos: Vec3) {
        world.context().entities.get_mut(id).unwrap().base.pos = pos;
        world.context().entities.moved(id);
    }

    fn holder_at(world: &mut MemoryWorld, name: &str, pos: Vec3) -> i32 {
        let id = world.add_mob(name, pos);
        with_mob(world, id, |mob| {
            mob.mob.no_ai = true;
            if let Some(ai) = &mut mob.ai {
                ai.goals.goals.clear();
                ai.targets.goals.clear();
            }
        });
        id
    }

    fn drop_goals(world: &mut MemoryWorld, id: i32) {
        with_mob(world, id, |mob| {
            if let Some(ai) = &mut mob.ai {
                ai.goals.goals.clear();
                ai.targets.goals.clear();
            }
        });
    }

    /// The lead stacks of the dropped item entities.
    fn dropped_leads(world: &MemoryWorld) -> usize {
        world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| match &entity.kind {
                EntityKind::Item(item) => item.stack().item().name() == "minecraft:lead",
                _ => false,
            })
            .count()
    }

    /// A still mob of type `name` on a lead held by a still chicken `distance` blocks away.
    fn still_on_a_lead(name: &str, distance: f64) -> (MemoryWorld, i32) {
        let mut world = flat();
        let mob = holder_at(&mut world, name, Vec3::new(0.5, 64.0, 0.5));
        world
            .context()
            .entities
            .get_mut(mob)
            .unwrap()
            .base
            .on_ground = true;
        let holder = holder_at(
            &mut world,
            "minecraft:chicken",
            Vec3::new(0.5 + distance, 64.0, 0.5),
        );
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(holder)));
        (world, mob)
    }

    #[test]
    fn the_elastic_pull_stops_the_horse_family_eating() {
        use entity::mob::kinds::abstract_horse::{HorseData, with_horse, with_horse_mut};
        for name in [
            "minecraft:horse",
            "minecraft:donkey",
            "minecraft:mule",
            "minecraft:skeleton_horse",
            "minecraft:zombie_horse",
            "minecraft:llama",
            "minecraft:trader_llama",
        ] {
            let (mut world, id) = still_on_a_lead(name, 9.0);
            with_mob(&mut world, id, |mob| {
                with_horse_mut(mob, |horse| horse.set_eating(true));
            });
            world.step(1);
            let eating = with_horse(entity_mob(&world, id).unwrap(), HorseData::is_eating);
            assert_eq!(eating, Some(false), "{name}");
        }
        for name in ["minecraft:camel", "minecraft:camel_husk"] {
            let (mut world, id) = still_on_a_lead(name, 9.0);
            with_mob(&mut world, id, |mob| {
                if let entity::mob::species::Species::Camel(data) = &mut mob.species {
                    data.camel.eating = true;
                }
                if let entity::mob::species::Species::CamelHusk(data) = &mut mob.species {
                    data.camel.eating = true;
                }
            });
            world.step(1);
            let mob = entity_mob(&world, id).unwrap();
            let state = entity::mob::kinds::camel::state(mob).unwrap();
            assert!(!state.eating, "{name}");
        }
    }

    #[test]
    fn the_elastic_pull_drops_a_happy_ghasts_flight_target() {
        let (mut world, id) = still_on_a_lead("minecraft:happy_ghast", 12.0);
        with_mob(&mut world, id, |mob| {
            let ai = mob.ai.as_mut().unwrap();
            ai.moves.set_wanted_position(-20.0, 70.0, 0.5, 1.0);
        });
        world.step(1);
        let ai = entity_mob(&world, id).unwrap().ai.as_ref().unwrap();
        assert!(!ai.moves.has_wanted());
    }

    #[test]
    fn the_home_radius_follows_the_elastic_distance() {
        for (name, radius) in [("minecraft:cow", 5), ("minecraft:happy_ghast", 9)] {
            let (mut world, id) = still_on_a_lead(name, 3.0);
            world.step(1);
            let home = entity_mob(&world, id).unwrap().mob.home.unwrap();
            assert_eq!(home.1, radius, "{name}");
        }
    }

    #[test]
    fn following_the_holder_depends_on_the_species() {
        use crate::entity::ai::Navigator;
        for (name, speed) in [
            ("minecraft:cow", Some(1.0)),
            ("minecraft:llama", Some(2.0)),
            ("minecraft:trader_llama", Some(2.0)),
            ("minecraft:allay", None),
        ] {
            let (mut world, id) = still_on_a_lead(name, 4.0);
            world.step(1);
            let ai = entity_mob(&world, id).unwrap().ai.as_ref().unwrap();
            let moving = (!ai.navigation.is_done()).then(|| ai.navigation.speed_modifier());
            assert_eq!(moving, speed, "{name}");
        }
    }

    #[test]
    fn only_pathfinder_mobs_set_a_home_and_follow() {
        use crate::entity::ai::Navigator;
        for name in ["minecraft:ghast", "minecraft:phantom", "minecraft:bat"] {
            let (mut world, id) = still_on_a_lead(name, 4.0);
            world.step(1);
            let mob = entity_mob(&world, id).unwrap();
            assert!(mob.mob.home.is_none(), "{name}");
            assert!(mob.ai.as_ref().unwrap().navigation.is_done(), "{name}");
        }
    }

    /// A leash holder on a vehicle it does not steer moves as the vehicle does.
    #[test]
    fn a_riding_holder_pulls_with_the_vehicles_movement() {
        let mut world = flat();
        let horse = spawn(&mut world, "minecraft:horse", 2.0, 0.5);
        let moved = Vec3::new(0.3, 0.0, 0.0);
        world.context().entities.get_mut(horse).unwrap().base.motion = moved;
        let mut facts = PlayerFacts::standing(7, Vec3::new(2.0, 65.0, 0.5));
        facts.vehicle = Some(horse);
        world.add_player(facts);
        assert_eq!(player_view(&world, &facts).motion, moved);
    }

    #[test]
    fn knot_binds_the_players_mobs_and_frees_them() {
        let mut world = flat();
        world.put(BlockPos::new(2, 64, 2), fence());
        let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, mob);
        // The saved holder is the player's UUID (the player is not in the store).
        store_leash(&mut world, mob, Some(LeashData::new(Holder::Entity(42))));

        assert!(bind_player_mobs(&mut world, 42, BlockPos::new(2, 64, 2)));
        let knot = find_knot(&world, BlockPos::new(2, 64, 2)).expect("a knot");
        assert_eq!(
            leash_of(&world, mob).unwrap().holder(),
            Some(Holder::Knot(BlockPos::new(2, 64, 2)))
        );
        assert!(world.context_ref().entities.get(knot).is_some());

        // The last mob leaving discards the knot and drops the lead.
        assert!(drop_leash(
            &mut world,
            mob,
            true,
            UnleashReason::PlayerUnleash
        ));
        assert!(find_knot(&world, BlockPos::new(2, 64, 2)).is_none());
        assert_eq!(dropped_leads(&world), 1);
    }

    /// The tying sound plays at the knot (`playPlacementSound`), 0.375 above the block.
    #[test]
    fn fence_tying_sounds_at_the_knot() {
        let mut world = flat();
        let pos = BlockPos::new(2, 64, 2);
        world.put(pos, fence());
        let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, mob);
        store_leash(&mut world, mob, Some(LeashData::new(Holder::Entity(42))));

        assert!(bind_player_mobs(&mut world, 42, pos));
        let heard: Vec<[f64; 3]> = world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                crate::world::events::WorldEvent::Sound { pos, .. } => Some(*pos),
                _ => None,
            })
            .collect();
        assert_eq!(heard, [[2.5, 64.375, 2.5]]);
    }

    /// Tying a led mob to a fence posts `block_attach` at the fence centre with the
    /// player (`LeadItem.bindPlayerMobs`); using the knot posts it again at the knot,
    /// both when the mob moves to the player and when it moves back to the knot
    /// (`LeashFenceKnotEntity.interact` posts the same event for both directions).
    #[test]
    fn fence_lead_attach_posts_block_attach() {
        use crate::world::PlayerFacts;
        use crate::world::game_event::{GameEvent, block_center};

        let mut world = flat();
        let pos = BlockPos::new(2, 64, 2);
        world.put(pos, fence());
        world.listen(pos, 16);
        world.add_player(PlayerFacts::standing(42, Vec3::new(2.5, 64.0, 1.5)));
        let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, mob);
        store_leash(&mut world, mob, Some(LeashData::new(Holder::Entity(42))));

        assert!(bind_player_mobs(&mut world, 42, pos));
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::BLOCK_ATTACH]
        );
        assert_eq!(posts[0].origin, block_center(pos));
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(42)));

        let knot = find_knot(&world, pos).expect("a knot");
        let knot_pos = position(&world, knot).unwrap();
        // Release at the knot: the mob returns to the player; the same event posts.
        assert!(interact_knot(
            &mut world,
            knot,
            EntityRef::Player(42),
            false,
            true
        ));
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::BLOCK_ATTACH]
        );
        assert_eq!(posts[0].origin, knot_pos);
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(42)));

        // The knot discarded itself when its last mob left; tying the mob to the fence
        // again (a fresh knot) posts at the fence centre once more.
        assert!(bind_player_mobs(&mut world, 42, pos));
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::BLOCK_ATTACH]
        );
        assert_eq!(posts[0].origin, block_center(pos));
    }

    #[test]
    fn elastic_pull_adds_force_toward_the_holder() {
        let mut world = flat();
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        let holder = holder_at(&mut world, "minecraft:chicken", Vec3::new(10.5, 64.0, 0.5));
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(holder)));

        world.step(1);
        let motion = base(&world, mob).motion;
        assert!(motion.x > 0.0, "{motion:?}");
        // The home follows the holder.
        assert_eq!(
            entity_mob(&world, mob)
                .unwrap()
                .mob
                .home
                .map(|(pos, r)| (pos.x, r)),
            Some((10, 5))
        );
    }

    /// The dampened spring pins its arithmetic: the torque comes from the undampened
    /// displacement (even when the pull is then scaled by the widened `0.3F`), the
    /// dampening test is the sign of the motion along the displacement, and a pair
    /// exactly at the slack length still answers with a zero pull.
    #[test]
    fn dampened_spring_pins_torque_dampening_and_slack() {
        let pivot = Vec3::new(10.0, 0.0, 0.0);
        let object = Vec3::ZERO;
        let lever = Vec3::new(0.0, 0.0, 2.0);
        // Moving along the pull: the force is scaled by the widened float factor,
        // the torque keeps the full undampened displacement.
        let (force, torque) =
            dampened_spring(pivot, object, 4.0, Vec3::new(1.0, 0.0, 0.0), lever).expect("taut");
        #[allow(clippy::float_cmp, reason = "the widened factor is pinned exactly")]
        {
            assert_eq!(force.x, 6.0 * f64::from(0.3_f32));
            assert_eq!(force.y, 0.0);
            assert_eq!(force.z, 0.0);
            assert_eq!(torque, 12.0);
        }
        // Moving against the pull: no scaling, same torque.
        let (force, torque) =
            dampened_spring(pivot, object, 4.0, Vec3::new(-1.0, 0.0, 0.0), lever).expect("taut");
        #[allow(clippy::float_cmp, reason = "exact spring values")]
        {
            assert_eq!(force, Vec3::new(6.0, 0.0, 0.0));
            assert_eq!(torque, 12.0);
        }
        // Torque subtraction order on the z displacement: `lever.z * x - lever.x * z`.
        let (force, torque) = dampened_spring(
            Vec3::new(0.0, 0.0, 10.0),
            object,
            4.0,
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(2.0, 0.0, 5.0),
        )
        .expect("taut");
        #[allow(clippy::float_cmp, reason = "exact spring values")]
        {
            assert_eq!(force, Vec3::new(0.0, 0.0, 6.0));
            assert_eq!(torque, -12.0);
        }
        // Slack guard: shorter than the slack length is `None`, exactly at it is zero.
        assert!(
            dampened_spring(pivot, object, 11.0, Vec3::ZERO, lever).is_none(),
            "slack"
        );
        let (force, torque) =
            dampened_spring(pivot, object, 10.0, Vec3::ZERO, lever).expect("at the slack length");
        #[allow(clippy::float_cmp, reason = "exact spring values")]
        {
            assert_eq!(force, Vec3::ZERO);
            assert_eq!(torque, 0.0);
        }
    }

    #[test]
    fn snap_distance_breaks_the_leash_with_a_drop() {
        let mut world = flat();
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        let holder = holder_at(&mut world, "minecraft:chicken", Vec3::new(15.5, 64.0, 0.5));
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(holder)));

        world.step(1);
        assert!(leash_of(&world, mob).is_none());
        assert_eq!(dropped_leads(&world), 1);
    }

    /// The base tick of a dying mob runs its leash: the lead drops, one for every holder,
    /// and no second one when the mob is removed or the holder leaves later. The mob-drops
    /// rule has no part in it; with entity drops off the leash clears without a lead.
    #[test]
    fn a_dying_leashed_mob_drops_its_lead_once() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum By {
            Mob,
            Player,
            Knot,
        }
        for (by, mob_drops, entity_drops, leads) in [
            (By::Mob, true, true, 1),
            (By::Player, true, true, 1),
            (By::Knot, true, true, 1),
            (By::Player, false, true, 1),
            (By::Player, true, false, 0),
            (By::Knot, true, false, 0),
        ] {
            let case = format!("{by:?} mob_drops {mob_drops} entity_drops {entity_drops}");
            let mut world = flat();
            world.context().rules.mob_drops = mob_drops;
            world.context().rules.entity_drops = entity_drops;
            world.put(BlockPos::new(2, 64, 2), fence());
            let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
            drop_goals(&mut world, mob);
            let holder = match by {
                By::Mob => EntityRef::Stored(holder_at(
                    &mut world,
                    "minecraft:chicken",
                    Vec3::new(3.5, 64.0, 0.5),
                )),
                By::Player => {
                    // An entity id that no spawned mob has.
                    let mut facts = PlayerFacts::standing(100_000, Vec3::new(3.5, 64.0, 0.5));
                    facts.uuid = 42;
                    world.add_player(facts);
                    EntityRef::Player(100_000)
                }
                By::Knot => EntityRef::Stored(
                    get_or_create_knot(&mut world, BlockPos::new(2, 64, 2)).unwrap(),
                ),
            };
            assert!(set_leashed_to(&mut world, mob, holder), "{case}");
            world.step(1);
            assert!(leash_of(&world, mob).is_some(), "{case}");

            with_mob(&mut world, mob, |mob| mob.living.health = 0.0);
            world.step(1);
            assert!(leash_of(&world, mob).is_none(), "{case}");
            assert_eq!(dropped_leads(&world), leads, "{case}");
            if by == By::Knot {
                assert!(
                    find_knot(&world, BlockPos::new(2, 64, 2)).is_none(),
                    "{case}"
                );
            }
            if let EntityRef::Stored(holder) = holder
                && by == By::Mob
            {
                with_mob(&mut world, holder, |holder| holder.living.health = 0.0);
            }
            world.step(25);
            assert!(world.context_ref().entities.get(mob).is_none(), "{case}");
            assert_eq!(dropped_leads(&world), leads, "{case}");
        }
    }

    /// A creature that goes into a bucket leaves its lead (`Bucketable.bucketMobPickup` drops
    /// the leash before the creature leaves): on a fence, held by another player, and none
    /// for a creature that was not on a lead.
    #[test]
    fn a_leashed_axolotl_taken_with_a_bucket_leaves_its_lead() {
        use crate::entity::mob::MobCtx;
        use crate::entity::mob::bucket::mob_bucket_pickup;
        use crate::entity::players::NoPlayers;
        use crate::interaction::place_context::Hand;
        use plank_data::GameVersion;
        use plank_data::game_data::select_version;

        const TAKER: i32 = 1;
        const OTHER: i32 = 2;
        // Every case in both releases, all of them reported.
        let cases = [("no lead", 0), ("fence", 1), ("another player", 1)];
        let versions = [GameVersion::V26_3, GameVersion::V26_4];
        let mut found = Vec::new();
        let mut expected = Vec::new();
        for (version, (case, leads)) in versions
            .into_iter()
            .flat_map(|version| cases.map(|case| (version, case)))
        {
            let _selection = select_version(version);
            let mut world = flat();
            world.put(BlockPos::new(2, 64, 2), fence());
            let mob = spawn(&mut world, "minecraft:axolotl", 1.5, 1.5);
            drop_goals(&mut world, mob);
            let mut taker = PlayerFacts::standing(TAKER, Vec3::new(3.5, 64.0, 0.5));
            taker.uuid = 41;
            taker.hands[0] = plank_items::ItemId::from_name("minecraft:water_bucket").unwrap();
            world.add_player(taker);
            let mut other = PlayerFacts::standing(OTHER, Vec3::new(3.5, 64.0, 1.5));
            other.uuid = 42;
            world.add_player(other);
            let holder = match case {
                "fence" => Some(EntityRef::Stored(
                    get_or_create_knot(&mut world, BlockPos::new(2, 64, 2)).unwrap(),
                )),
                "another player" => Some(EntityRef::Player(OTHER)),
                _ => None,
            };
            if let Some(holder) = holder {
                assert!(set_leashed_to(&mut world, mob, holder), "{case}");
                world.step(1);
                assert!(leash_of(&world, mob).is_some(), "{case}");
            }
            let taken = mob_bucket_pickup(
                &mut MobCtx {
                    world: &mut world,
                    players: &mut NoPlayers,
                    id: mob,
                },
                TAKER,
                Hand::Main,
            );
            assert!(taken.consumes_action(), "{case}: {taken:?}");
            world.step(5);
            assert!(world.context_ref().entities.get(mob).is_none(), "{case}");
            expected.push((version, case, leads));
            found.push((version, case, dropped_leads(&world)));
        }
        assert_eq!(found, expected, "leads on the ground");
    }

    #[test]
    fn a_dead_holder_drops_the_lead() {
        let mut world = flat();
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        let holder = holder_at(&mut world, "minecraft:chicken", Vec3::new(3.5, 64.0, 0.5));
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(holder)));
        with_mob(&mut world, holder, |holder| holder.living.health = 0.0);

        world.step(1);
        assert!(leash_of(&world, mob).is_none());
        assert_eq!(dropped_leads(&world), 1);
    }

    /// A holder that cannot be resolved: the leash identity is kept while the mob's tick
    /// count is at most 100, and the lead drops (and the link clears) once it passes 100.
    #[test]
    fn an_unresolved_holder_times_out_after_100_ticks() {
        let mut world = flat();
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        // The saved form of the link (unresolved, as read from disk): a runtime attachment
        // is resolved and never times out.
        let saved = plank_nbt::Tag::Compound(
            plank_nbt::Compound::new().with("UUID", crate::entity::item::uuid_tag(42)),
        );
        store_leash(&mut world, mob, Some(LeashData::from_tag(&saved)));
        world
            .context()
            .entities
            .get_mut(mob)
            .unwrap()
            .base
            .tick_count = 0;

        world.step(100);
        assert!(leash_of(&world, mob).is_some(), "kept through tick 100");
        assert_eq!(dropped_leads(&world), 0);
        world.step(1);
        assert!(leash_of(&world, mob).is_none(), "dropped past tick 100");
        assert_eq!(dropped_leads(&world), 1);
    }

    /// A leash read from a save whose holder is not loaded: the identity is kept.
    #[test]
    fn a_holder_not_loaded_yet_keeps_identity_and_links() {
        let mut world = flat();
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        let holder = holder_at(&mut world, "minecraft:chicken", Vec3::new(3.5, 64.0, 0.5));
        let uuid = world.context_ref().entities.get(holder).unwrap().base.uuid;
        let tag = LeashData::new(Holder::Entity(uuid)).to_tag().unwrap();
        store_leash(&mut world, mob, Some(LeashData::from_tag(&tag)));

        let removed = remove_entity(&mut world, holder, RemovalReason::UnloadedToChunk).unwrap();
        world.step(2);
        assert!(leash_of(&world, mob).is_some());
        assert_eq!(dropped_leads(&world), 0);

        // The holder loads under the same id and UUID: the leash resolves.
        let mut record = removed;
        record.base.removal = None;
        add_fresh_entity(&mut world, record);
        world.step(1);
        assert!(leash_of(&world, mob).is_some());
        assert!(entity_mob(&world, mob).unwrap().mob.home.is_some());
    }

    #[test]
    fn a_saved_knot_holder_is_restored_on_its_fence() {
        let mut world = flat();
        world.put(BlockPos::new(2, 64, 2), fence());
        let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, mob);
        let knot = get_or_create_knot(&mut world, BlockPos::new(2, 64, 2)).unwrap();
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(knot)));
        // As after a reload: the leash comes back from its saved tag, unresolved.
        let saved = leash_of(&world, mob).unwrap().to_tag().unwrap();
        store_leash(&mut world, mob, Some(LeashData::from_tag(&saved)));
        remove_entity(&mut world, knot, RemovalReason::Discarded);
        assert!(find_knot(&world, BlockPos::new(2, 64, 2)).is_none());

        world.step(1);
        assert!(find_knot(&world, BlockPos::new(2, 64, 2)).is_some());
        assert!(leash_of(&world, mob).is_some());
    }

    #[test]
    fn a_removed_live_knot_frees_its_mobs() {
        let mut world = flat();
        world.put(BlockPos::new(2, 64, 2), fence());
        let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, mob);
        let knot = get_or_create_knot(&mut world, BlockPos::new(2, 64, 2)).unwrap();
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(knot)));
        // A plugin removes the live knot: its mobs drop their leads.
        remove_entity(&mut world, knot, RemovalReason::Discarded);

        world.step(1);
        assert!(leash_of(&world, mob).is_none());
        assert_eq!(dropped_leads(&world), 1);
    }

    #[test]
    fn a_knot_without_its_fence_frees_its_mobs() {
        let mut world = flat();
        world.put(BlockPos::new(2, 64, 2), fence());
        let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, mob);
        let knot = get_or_create_knot(&mut world, BlockPos::new(2, 64, 2)).unwrap();
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(knot)));
        world.put(BlockPos::new(2, 64, 2), stone());

        world.step(1);
        assert!(leash_of(&world, mob).is_none());
        assert!(find_knot(&world, BlockPos::new(2, 64, 2)).is_none());
        assert_eq!(dropped_leads(&world), 1);
    }

    #[test]
    fn close_range_sets_home_and_navigates() {
        let mut world = flat();
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        let holder = holder_at(&mut world, "minecraft:chicken", Vec3::new(2.0, 64.0, 0.5));
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(holder)));

        world.step(1);
        assert!(leash_of(&world, mob).is_some());
        assert!(entity_mob(&world, mob).unwrap().mob.home.is_some());
        assert_eq!(dropped_leads(&world), 0);
    }

    /// Vanilla keeps the removed player object as the holder: a player of the same UUID who
    /// is back before the mob ticks again is not that holder.
    #[test]
    fn a_holder_that_was_gone_is_not_relinked_to_its_return() {
        let mut world = flat();
        world.add_player(crate::world::PlayerFacts::standing(
            7,
            Vec3::new(0.5, 64.0, 0.5),
        ));
        let uuid = world.players()[0].uuid;
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        store_leash(&mut world, mob, Some(LeashData::new(Holder::Entity(uuid))));
        world.step(1);
        assert!(leash_of(&world, mob).is_some());

        holders_gone(&mut world.context().entities, &FxHashSet::from_iter([uuid]));
        // Leaving spectator does not bring back a holder that is gone for good.
        holder_spectator(&mut world.context().entities, uuid, false);
        world.context().events.entities.take();
        world.step(1);

        assert!(leash_of(&world, mob).is_none());
        assert_eq!(dropped_leads(&world), 1);
        let events = world.context_ref().events.entities.events();
        let lead = events
            .iter()
            .position(|event| matches!(event, entity::events::EntityEvent::Spawned { .. }));
        let cut = events.iter().position(|event| {
            matches!(
                event,
                entity::events::EntityEvent::LeashLink { holder: 0, .. }
            )
        });
        assert!(
            lead.is_some() && lead < cut,
            "the lead goes out first: {events:?}"
        );
    }

    /// A leash read from a save has no live holder yet: it relinks by UUID.
    #[test]
    fn an_unresolved_leash_outlives_its_holders_quit() {
        let mut world = flat();
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        let tag = LeashData::new(Holder::Entity(42)).to_tag().unwrap();
        store_leash(&mut world, mob, Some(LeashData::from_tag(&tag)));

        holders_gone(&mut world.context().entities, &FxHashSet::from_iter([42]));
        world.step(1);

        assert!(leash_of(&world, mob).is_some());
        assert_eq!(dropped_leads(&world), 0);
    }

    #[test]
    fn the_leash_hooks_can_refuse_and_keep_the_leash() {
        use std::sync::Arc;

        use crate::hooks::HookId;
        use crate::hooks::recording::{Answer, RecordingHooks};

        let hooks = Arc::new(RecordingHooks::new());
        let mut world = flat();
        world.context().hooks = hooks.clone();
        world.add_player(crate::world::PlayerFacts::standing(
            7,
            Vec3::new(0.5, 64.0, 0.5),
        ));
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        let stack = lead_stack();

        hooks.answer(HookId::Leash, Answer::Cancel);
        let outcome = interact(
            &mut world,
            mob,
            EntityRef::Player(7),
            7,
            false,
            true,
            &stack,
        )
        .unwrap();
        assert_eq!(
            outcome.result,
            crate::interaction::use_on::InteractionResult::Pass
        );
        assert!(leash_of(&world, mob).is_none());

        hooks.allow(HookId::Leash);
        let outcome = interact(
            &mut world,
            mob,
            EntityRef::Player(7),
            7,
            false,
            true,
            &stack,
        )
        .unwrap();
        assert!(outcome.tied);

        // A cancelled unleash keeps the leash for a reason Paper honours.
        hooks.answer(HookId::Unleash, Answer::Cancel);
        assert!(!drop_leash(&mut world, mob, true, UnleashReason::Distance));
        assert!(leash_of(&world, mob).is_some());
        // The holder-gone reason ignores the cancel.
        assert!(drop_leash(&mut world, mob, true, UnleashReason::HolderGone));
        assert!(leash_of(&world, mob).is_none());
    }

    /// Sneaking at a mob with held ones ties them to it and posts `entity_action` at the
    /// centre of its block; taking a lead off posts `entity_interact` at the mob.
    #[test]
    fn leash_clicks_post_the_players_events() {
        use crate::world::PlayerFacts;
        use crate::world::game_event::{GameEvent, block_center};

        let mut world = flat();
        world.listen(BlockPos::new(2, 64, 2), 16);
        let mut facts = PlayerFacts::standing(7, Vec3::new(2.5, 64.0, 1.5));
        facts.sneaking = true;
        world.add_player(facts);
        let led = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, led);
        store_leash(&mut world, led, Some(LeashData::new(Holder::Entity(42))));
        let target = spawn(&mut world, "minecraft:cow", 3.25, 1.75);
        drop_goals(&mut world, target);
        world.take_game_events();
        let player = EntityRef::Player(7);
        let empty = ItemStack::EMPTY;

        interact(&mut world, target, player, 42, true, true, &empty).expect("tied");
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::ENTITY_ACTION);
        assert_eq!(posts[0].origin, block_center(BlockPos::new(3, 64, 1)));
        assert_eq!(posts[0].context.source, Some(player));
        assert!(posts[0].context.source_flags.stepping_carefully);

        store_leash(&mut world, target, Some(LeashData::new(Holder::Entity(42))));
        let at = base(&world, target).pos;
        interact(&mut world, target, player, 42, false, true, &empty).expect("untied");
        let posts = world.take_game_events();
        let interactions: Vec<_> = posts
            .iter()
            .filter(|post| post.event == GameEvent::ENTITY_INTERACT)
            .collect();
        assert_eq!(interactions.len(), 1, "{posts:?}");
        assert_eq!(interactions[0].origin, at);
        assert_eq!(interactions[0].context.source, Some(player));
    }

    #[test]
    fn changing_the_holder_frees_the_old_knot() {
        let mut world = flat();
        world.put(BlockPos::new(2, 64, 2), fence());
        let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, mob);
        let knot = get_or_create_knot(&mut world, BlockPos::new(2, 64, 2)).unwrap();
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(knot)));
        let chicken = holder_at(&mut world, "minecraft:chicken", Vec3::new(4.0, 64.0, 0.5));

        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(chicken)));
        assert_eq!(
            leash_of(&world, mob).unwrap().holder(),
            Some(Holder::Entity(base(&world, chicken).uuid))
        );
        // The knot held nothing any more: it is gone.
        assert!(find_knot(&world, BlockPos::new(2, 64, 2)).is_none());
    }

    #[test]
    fn a_lead_on_a_fence_without_held_mobs_does_nothing() {
        let mut world = flat();
        world.put(BlockPos::new(2, 64, 2), fence());
        let mob = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, mob);
        assert!(!bind_player_mobs(&mut world, 42, BlockPos::new(2, 64, 2)));
        assert!(find_knot(&world, BlockPos::new(2, 64, 2)).is_none());
    }

    /// The mobs whose class answers `supportQuadLeash` with true, the same in the official
    /// 26.3 and 26.4 classes: `AbstractHorse` with its subclasses, but not `Llama` (and so
    /// not the trader llama), and `Sniffer`. Boats and rafts (`AbstractBoat`) do too.
    const FOUR_POINT_MOBS: [&str; 8] = [
        "minecraft:camel",
        "minecraft:camel_husk",
        "minecraft:donkey",
        "minecraft:horse",
        "minecraft:mule",
        "minecraft:skeleton_horse",
        "minecraft:sniffer",
        "minecraft:zombie_horse",
    ];

    #[test]
    fn four_leash_points_go_to_the_official_species() {
        use crate::entity::mob::species::Species;
        use crate::entity::vehicle::{BoatWood, VehicleKind};

        plank_mojang::testing::install_registries().expect("official server jar");
        let types = plank_data::registry::static_registry("minecraft:entity_type").unwrap();
        let mut four = Vec::new();
        for id in 0..u32::try_from(types.len()).unwrap() {
            let type_id = i32::try_from(id).unwrap();
            if Species::for_type(type_id) == Species::Generic {
                continue;
            }
            let name = types.entry(id).unwrap();
            let mut world = flat();
            let mob = spawn(&mut world, name, 0.5, 0.5);
            if supports_quad_leash(&world, mob) {
                four.push(name);
            }
        }
        four.sort_unstable();
        assert_eq!(four, FOUR_POINT_MOBS);

        let mut world = flat();
        let boat = VehicleKind::Boat {
            wood: BoatWood::Oak,
            chest: false,
        }
        .spawn(&mut world, Vec3::new(0.5, 64.0, 0.5), 0.0)
        .unwrap();
        assert!(supports_quad_leash(&world, boat));
    }

    /// A mob in a vehicle: a riding mob keeps its leash (its ride tick still runs the leash
    /// tick), attaching a leash dismounts it (`Leashable.setLeashedTo` stops riding), and a
    /// leash that snaps does not.
    #[test]
    fn a_mob_in_a_vehicle_keeps_its_leash_but_a_new_attachment_dismounts_it() {
        use crate::entity::vehicle::{BoatWood, VehicleKind};

        let mut world = flat();
        let mob = spawn(&mut world, "minecraft:cow", 0.5, 0.5);
        drop_goals(&mut world, mob);
        let holder = holder_at(&mut world, "minecraft:chicken", Vec3::new(2.0, 64.0, 0.5));
        let boat = VehicleKind::Boat {
            wood: BoatWood::Oak,
            chest: false,
        }
        .spawn(&mut world, Vec3::new(0.5, 64.0, 0.5), 0.0)
        .unwrap();

        // A leashed mob that boards keeps its leash: the ride tick runs the leash tick too.
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(holder)));
        assert!(crate::entity::mount::mount(&mut world, mob, boat));
        assert_eq!(base(&world, mob).vehicle, Some(boat));
        world.step(1);
        assert!(leash_of(&world, mob).is_some());
        assert_eq!(base(&world, mob).vehicle, Some(boat));

        // Attaching a leash to a riding mob dismounts it.
        let other = holder_at(&mut world, "minecraft:chicken", Vec3::new(4.0, 64.0, 0.5));
        assert!(set_leashed_to(&mut world, mob, EntityRef::Stored(other)));
        assert_eq!(base(&world, mob).vehicle, None);
        assert!(base(&world, boat).passenger_ids.is_empty());

        // Wait out the 60-tick boarding cooldown the dismount set
        // (`Entity.BOARDING_COOLDOWN`), then board again.
        world.step(60);
        assert!(leash_of(&world, mob).is_some());

        // A leash that snaps does not dismount: the mob stays in its boat.
        assert!(crate::entity::mount::mount(&mut world, mob, boat));
        relocate(&mut world, other, Vec3::new(40.0, 64.0, 0.5));
        world.step(1);
        assert!(leash_of(&world, mob).is_none());
        assert_eq!(base(&world, mob).vehicle, Some(boat));
    }

    /// The mob types `Mob.canBeLeashed` and its overrides refuse when fresh.
    const NOT_LEASHABLE: &[&str] = &[
        // `Enemy`, the hoglin and the zoglin excepted.
        "blaze",
        "bogged",
        "breeze",
        "cave_spider",
        "creaking",
        "creeper",
        "drowned",
        "elder_guardian",
        "ender_dragon",
        "enderman",
        "endermite",
        "evoker",
        "frostbite",
        "ghast",
        "giant",
        "guardian",
        "husk",
        "illusioner",
        "magma_cube",
        "parched",
        "phantom",
        "piglin",
        "piglin_brute",
        "pillager",
        "ravager",
        "shulker",
        "silverfish",
        "skeleton",
        "slime",
        "spider",
        "stray",
        "vex",
        "vindicator",
        "warden",
        "witch",
        "wither",
        "wither_skeleton",
        "zombie",
        "zombie_villager",
        "zombified_piglin",
        // `AmbientCreature`, `WaterAnimal`, `Panda`, `Turtle`, `AbstractVillager`, and the
        // sulfur cube without a body item.
        "bat",
        "cod",
        "pufferfish",
        "salmon",
        "tadpole",
        "tropical_fish",
        "panda",
        "turtle",
        "villager",
        "wandering_trader",
        "sulfur_cube",
    ];

    /// The mob types that are leashable when fresh.
    const LEASHABLE: &[&str] = &[
        "allay",
        "armadillo",
        "axolotl",
        "bee",
        "camel",
        "camel_husk",
        "cat",
        "chicken",
        "copper_golem",
        "cow",
        "dolphin",
        "donkey",
        "fox",
        "frog",
        "glow_squid",
        "goat",
        "happy_ghast",
        "hoglin",
        "horse",
        "iron_golem",
        "llama",
        "mooshroom",
        "mule",
        "nautilus",
        "ocelot",
        "parrot",
        "pig",
        "polar_bear",
        "rabbit",
        "sheep",
        "skeleton_horse",
        "sniffer",
        "snow_golem",
        "squid",
        "strider",
        "trader_llama",
        "wolf",
        "zoglin",
        "zombie_horse",
        "zombie_nautilus",
    ];

    /// Whether a lead held next to the mob `id` may be attached to it.
    fn takes_a_lead(world: &MemoryWorld, id: i32) -> bool {
        let at = base(world, id).pos;
        // An entity id that no spawned mob has.
        let mut facts = PlayerFacts::standing(100_000, at);
        facts.uuid = 42;
        can_have_leash_attached_to(world, id, &player_view(world, &facts))
    }

    #[test]
    fn every_species_follows_its_class_chain_at_the_lead() {
        let mut world = flat();
        let mut wrong = Vec::new();
        for (names, expected) in [(LEASHABLE, true), (NOT_LEASHABLE, false)] {
            for name in names {
                let id = spawn(&mut world, &format!("minecraft:{name}"), 1.5, 1.5);
                if takes_a_lead(&world, id) != expected {
                    wrong.push((*name, !expected));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
        for ty in 0.. {
            let Some(full) = crate::entity::types::type_name(ty) else {
                break;
            };
            let name = full.trim_start_matches("minecraft:");
            assert!(
                entity::mob::species::Species::for_type(ty)
                    == entity::mob::species::Species::Generic
                    || LEASHABLE.contains(&name)
                    || NOT_LEASHABLE.contains(&name),
                "{name} is not listed"
            );
        }
    }

    #[test]
    fn the_lead_rules_that_read_the_mobs_state() {
        use entity::mob::species::Species;
        let mut world = flat();
        let cube = spawn(&mut world, "minecraft:sulfur_cube", 1.5, 1.5);
        with_mob(&mut world, cube, |mob| {
            if let Species::SulfurCube(data) = &mut mob.species {
                data.has_body = true;
            }
        });
        assert!(takes_a_lead(&world, cube));

        let husk = spawn(&mut world, "minecraft:camel_husk", 3.5, 1.5);
        let husk_rider = spawn(&mut world, "minecraft:husk", 3.5, 1.5);
        assert!(crate::entity::mount::mount(&mut world, husk_rider, husk));
        assert!(!takes_a_lead(&world, husk));

        let horse = spawn(&mut world, "minecraft:zombie_horse", 6.5, 1.5);
        let horse_rider = spawn(&mut world, "minecraft:zombie", 6.5, 1.5);
        assert!(crate::entity::mount::mount(&mut world, horse_rider, horse));
        assert!(!takes_a_lead(&world, horse));
        with_mob(&mut world, horse, |mob| {
            if let Species::ZombieHorse(data) = &mut mob.species {
                data.horse.tame.tame = true;
            }
        });
        assert!(takes_a_lead(&world, horse));
    }

    /// A lead that is already on a mob that may not be leashed stays on it, cannot be moved to
    /// a knot or another holder, and its holder takes it off.
    #[test]
    fn a_lead_already_on_a_villager_stays_until_its_holder_takes_it() {
        let mut world = flat();
        let facts = PlayerFacts::standing(7, Vec3::new(2.5, 64.0, 1.5));
        let uuid = facts.uuid;
        world.add_player(facts);
        let villager = spawn(&mut world, "minecraft:villager", 1.5, 1.5);
        drop_goals(&mut world, villager);
        store_leash(
            &mut world,
            villager,
            Some(LeashData::new(Holder::Entity(uuid))),
        );
        world.step(5);
        assert!(leash_of(&world, villager).is_some());
        assert_eq!(dropped_leads(&world), 0);
        world.put(BlockPos::new(2, 64, 2), fence());
        assert!(!bind_player_mobs(&mut world, uuid, BlockPos::new(2, 64, 2)));
        let lead = lead_stack();
        interact(
            &mut world,
            villager,
            EntityRef::Player(7),
            uuid,
            false,
            true,
            &lead,
        )
        .expect("taken off");
        assert!(leash_of(&world, villager).is_none_or(|data| data.holder().is_none()));
        assert_eq!(dropped_leads(&world), 1);
    }

    /// The secondary use moves the held mobs only to a mob that may be leashed itself.
    #[test]
    fn held_mobs_are_not_tied_to_a_mob_that_may_not_be_leashed() {
        let mut world = flat();
        let mut facts = PlayerFacts::standing(7, Vec3::new(2.5, 64.0, 1.5));
        facts.sneaking = true;
        let uuid = facts.uuid;
        world.add_player(facts);
        let led = spawn(&mut world, "minecraft:cow", 1.5, 1.5);
        drop_goals(&mut world, led);
        store_leash(&mut world, led, Some(LeashData::new(Holder::Entity(uuid))));
        let zombie = spawn(&mut world, "minecraft:zombie", 3.5, 1.5);
        drop_goals(&mut world, zombie);
        let empty = ItemStack::EMPTY;
        let outcome = interact(
            &mut world,
            zombie,
            EntityRef::Player(7),
            uuid,
            true,
            true,
            &empty,
        );
        assert_eq!(outcome, None);
        assert_eq!(
            leash_of(&world, led).and_then(|data| data.holder()),
            Some(Holder::Entity(uuid))
        );
    }
}
