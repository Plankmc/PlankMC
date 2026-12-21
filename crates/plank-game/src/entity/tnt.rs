//! Primed TNT (M10 design D18): priming from every source, the tick (Spigot's cap, gravity,
//! `move`, block effects, drag, ground damping, the fuse, the explosion **then** the discard,
//! Paper's order; the fluid update otherwise) and the keys `fuse`, `block_state`,
//! `explosion_power` (only when it is not 4) and `owner`. The block side is
//! [`crate::blocks::tnt`]; explosions are [`crate::world::explosion`].
//!
//! # Spawning (`new PrimedTnt(level, x, y, z, owner)`)
//!
//! The entity starts at the block's bottom centre with a fuse of 80 and a launch of 0.02
//! sideways in a random direction and 0.2 up; its UUID and the launch angle come from the
//! level's entity random (Paper), in that order. [`prime`] (redstone, fire, flint and steel,
//! fire charges, dispensers, unstable TNT) refuses when `tnt_explodes` is false and plays
//! `entity.tnt.primed` (blocks, volume 1, pitch 1) at the entity after it is added (S2: the
//! spawn bundle first). A chained TNT ([`spawn_chained`], an explosion's `wasExploded`) draws
//! its fuse `nextInt(20) + 10` from the level random and plays no sound.
//!
//! # The tick (`PrimedTnt.tick`)
//!
//! 1. Spigot's `max-tnt-per-tick` (100): the counter counts every TNT tick; the 101st TNT of a
//!    tick and later skip their tick (the application resets the counter after step 6b′).
//! 2. Gravity 0.04 (none with `NoGravity`), `Entity.move` with the TNT's facts, the block
//!    contact pass over the tick's movements; a collision asks the tracker for precise
//!    positions.
//! 3. Drag × 0.98; on the ground × (0.7, −0.5, 0.7).
//! 4. The fuse counts down (synched index 8); at 0 the TNT explodes at its position raised by
//!    `height / 16` with its power and the `tnt` interaction (its damage source carries the
//!    TNT's feet, the shields' blocking angle, M10b B42), then is discarded (Paper's order:
//!    the `explode` packet before its `remove_entities`, S2); otherwise the fluid update
//!    (pushes, the splash).
//!
//! # Known differences (design §5)
//!
//! * Vanilla resolves the saved `owner` UUID back to the entity lazily; Plank keeps the owner
//!   as an entity only in [`PrimedTnt::owner_ref`] while the TNT stays loaded, so a TNT loaded
//!   from disk explodes with `explosion` instead of `player_explosion` and chains without an
//!   owner entity.
//! * The synched fuse and block state of a TNT loaded from disk or summoned are written by its
//!   first tick (the application's view adds them to the pairing data from the record).

use std::sync::OnceLock;

use plank_types::{BlockPos, Vec3};

use super::data::DataValue;
use super::events::EntityEvent;
use super::physics::{fluid, inside, movement};
use super::{Entity, EntityBase, EntityKind, EntityRef, RemovalReason, add_fresh_entity};
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::explosion::{self, ExplosionParams};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// `PrimedTnt.DEFAULT_FUSE_TIME`.
pub const DEFAULT_FUSE: i32 = 80;
/// `PrimedTnt.DEFAULT_EXPLOSION_POWER`.
pub const DEFAULT_EXPLOSION_POWER: f32 = 4.0;
/// Spigot's `max-tnt-per-tick` default (D2): the 101st TNT of a tick and later skip their
/// tick.
pub const MAX_TNT_PER_TICK: u32 = 100;
/// The synched fuse's index (`DATA_FUSE_ID`).
pub const DATA_FUSE: u8 = 8;
/// The synched block state's index (`DATA_BLOCK_STATE_ID`).
pub const DATA_BLOCK_STATE: u8 = 9;
/// The primed sound.
pub const PRIMED_SOUND: &str = "minecraft:entity.tnt.primed";
/// The launch's lateral speed.
const LAUNCH_SPEED: f64 = 0.02;
/// `(float) (Math.PI * 2)`, widened.
const TURN: f64 = 6.283_185_482_025_146_5;
/// The share of the height the explosion centre is raised by (`getY(0.0625)`).
const CENTRE_RAISE: f64 = 0.0625;

/// The fields of a `minecraft:tnt`.
#[derive(Debug, Clone, PartialEq)]
pub struct PrimedTnt {
    /// `fuse` (synched index 8).
    pub fuse: i32,
    /// `block_state` (synched index 9).
    pub block_state: u16,
    /// `explosion_power`.
    pub explosion_power: f32,
    /// `owner` (the UUID of the entity that primed it).
    pub owner: Option<u128>,
    /// The owner as an entity of the level, while known (not saved): the explosion's indirect
    /// source (`player_explosion`) and the owner of the TNT it chains.
    pub owner_ref: Option<EntityRef>,
    /// `usedPortal`: a portal moved it (set by [`mark_used_portal`], not saved), so its
    /// explosion uses the calculator that leaves Nether portal blocks standing.
    pub used_portal: bool,
}

impl PrimedTnt {
    /// A fresh primed TNT of `block_state` with the default fuse and power.
    pub const fn new(block_state: u16, owner: Option<u128>) -> Self {
        Self {
            fuse: DEFAULT_FUSE,
            block_state,
            explosion_power: DEFAULT_EXPLOSION_POWER,
            owner,
            owner_ref: None,
            used_portal: false,
        }
    }
}

/// `PrimedTnt.teleport`: a TNT a portal moved remembers it (`usedPortal`); the flag is not
/// saved, so a reloaded TNT is an ordinary one, as in vanilla.
pub fn mark_used_portal(entity: &mut Entity) {
    if let EntityKind::PrimedTnt(tnt) = &mut entity.kind {
        tnt.used_portal = true;
    }
}

/// Who primed a TNT: the entity, and its UUID when known (the saved `owner`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    /// The entity.
    pub entity: EntityRef,
    /// Its UUID.
    pub uuid: Option<u128>,
}

/// The `minecraft:entity_type` id of `minecraft:tnt`.
pub fn tnt_type_id() -> i32 {
    static ID: OnceLock<i32> = OnceLock::new();
    *ID.get_or_init(|| super::types::type_id("minecraft:tnt").unwrap_or(-1))
}

/// The default state of `minecraft:tnt`.
pub fn tnt_block() -> u16 {
    static STATE: OnceLock<u16> = OnceLock::new();
    *STATE.get_or_init(|| plank_data::blocks::default_state("minecraft:tnt").unwrap_or(0))
}

/// `setFuse`: the record's fuse and the synched value (left at the class default while it is
/// 80, so a fresh TNT sends no entity data, S2).
pub fn set_fuse(base: &mut EntityBase, tnt: &mut PrimedTnt, fuse: i32) {
    tnt.fuse = fuse;
    if fuse == DEFAULT_FUSE && base.data.get(DATA_FUSE).is_none() {
        return;
    }
    base.data.set(DATA_FUSE, DataValue::Int(fuse));
}

/// `new PrimedTnt(level, x, y, z, owner)` at `pos`: a fresh id, the UUID and the launch angle
/// from the entity random, fuse 80, the default TNT state and power (not added yet).
pub fn new_entity(world: &mut dyn BlockWorld, pos: Vec3, owner: Option<Owner>) -> Entity {
    let id = world.context().entity_ids.next();
    let uuid = insecure_uuid(&mut world.context().entity_random);
    let angle = world.context().entity_random.next_double() * TURN;
    let (width, height) =
        super::types::info(tnt_type_id()).map_or((0.98, 0.98), |info| (info.width, info.height));
    let mut base = EntityBase::new(id, uuid, tnt_type_id(), pos, width, height);
    base.motion = Vec3::new(
        -angle.sin() * LAUNCH_SPEED,
        f64::from(0.2_f32),
        -angle.cos() * LAUNCH_SPEED,
    );
    let mut tnt = PrimedTnt::new(tnt_block(), owner.and_then(|o| o.uuid));
    tnt.owner_ref = owner.map(|o| o.entity);
    Entity {
        base,
        kind: EntityKind::PrimedTnt(tnt),
    }
}

/// The spawn point of a TNT primed from the block at `pos`: its bottom centre.
fn bottom_centre(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    )
}

/// Whether a TNT may spawn at `pos` (its chunk is loaded).
fn can_spawn(world: &dyn BlockWorld, pos: Vec3) -> bool {
    #[allow(clippy::cast_possible_truncation, reason = "Java's Mth.floor")]
    let block = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    world.is_loaded(block)
}

/// `TntBlock.prime`: a primed TNT at the bottom centre of `pos` with its random launch angle
/// and `entity.tnt.primed`, unless `tnt_explodes` is false. Returns its id.
pub fn prime(world: &mut dyn BlockWorld, pos: BlockPos, source: Option<EntityRef>) -> Option<i32> {
    prime_owned(
        world,
        pos,
        source.map(|entity| Owner { entity, uuid: None }),
    )
}

/// [`prime`] with the owner's UUID (a player's use: the saved `owner`).
pub fn prime_owned(world: &mut dyn BlockWorld, pos: BlockPos, owner: Option<Owner>) -> Option<i32> {
    let source = owner.map(|owner| owner.entity);
    let id = spawn_primed(world, pos, owner)?;
    let context = source.map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(GameEvent::PRIME_FUSE, block_center(pos), &context);
    Some(id)
}

/// `SpawnTNTDispenseBehavior` (and 26.3's TNT dispense behaviour): a primed TNT at the
/// bottom centre of `pos` with no owner and the primed sound, posting `ENTITY_PLACE` at
/// `pos` instead of block priming's `PRIME_FUSE`. `None` unless `tnt_explodes` is on and
/// the chunk is loaded.
pub fn spawn_dispensed(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<i32> {
    let id = spawn_primed(world, pos, None)?;
    world.post_game_event(
        GameEvent::ENTITY_PLACE,
        block_center(pos),
        &GameEventContext::default(),
    );
    Some(id)
}

/// The shared spawn of [`prime_owned`] and [`spawn_dispensed`]: the entity, its addition
/// and the primed sound, without either's game event.
fn spawn_primed(world: &mut dyn BlockWorld, pos: BlockPos, owner: Option<Owner>) -> Option<i32> {
    if !world.context_ref().rules.tnt_explodes {
        return None;
    }
    let at = bottom_centre(pos);
    if !can_spawn(world.as_dyn(), at) {
        return None;
    }
    let entity = new_entity(world, at, owner);
    let id = add_fresh_entity(world, entity);
    play_primed_sound(world, at);
    Some(id)
}

/// `level.playSound(null, x, y, z, TNT_PRIMED, BLOCKS, 1, 1)` at a new TNT.
fn play_primed_sound(world: &mut dyn BlockWorld, pos: Vec3) {
    if let Some(sound) = crate::blocks::sign::sound_id(PRIMED_SOUND) {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
    }
}

/// `TntBlock.wasExploded`: unless `tnt_explodes` is false, a TNT at the bottom centre of `pos`
/// owned by the explosion's indirect source, with a fuse of `nextInt(80 / 4) + 80 / 8` from
/// the level random and no sound. Returns its id.
pub fn spawn_chained(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    explosion: &ExplosionParams,
) -> Option<i32> {
    if !world.context_ref().rules.tnt_explodes {
        return None;
    }
    let at = bottom_centre(pos);
    if !can_spawn(world.as_dyn(), at) {
        return None;
    }
    let owner = explosion::indirect_source(world.as_dyn(), explosion).map(|entity| Owner {
        entity,
        uuid: owner_uuid(world.as_dyn(), explosion),
    });
    let mut entity = new_entity(world, at, owner);
    let fuse = world.context().random.next_int_bounded(DEFAULT_FUSE / 4) + DEFAULT_FUSE / 8;
    if let Entity {
        base,
        kind: EntityKind::PrimedTnt(tnt),
    } = &mut entity
    {
        set_fuse(base, tnt, fuse);
    }
    Some(add_fresh_entity(world, entity))
}

/// The saved owner of the TNT that caused `explosion`, if a TNT did.
fn owner_uuid(world: &dyn BlockWorld, explosion: &ExplosionParams) -> Option<u128> {
    let EntityRef::Stored(id) = explosion.source? else {
        return None;
    };
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::PrimedTnt(tnt) => tnt.owner,
        _ => None,
    }
}

/// The TNT record `id`.
fn tnt_mut(world: &mut dyn BlockWorld, id: i32) -> Option<(&mut EntityBase, &mut PrimedTnt)> {
    match world.context().entities.get_mut(id)? {
        Entity {
            base,
            kind: EntityKind::PrimedTnt(tnt),
        } => Some((base, tnt)),
        _ => None,
    }
}

/// One `PrimedTnt.tick` of the entity `id`; see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    // 1. Spigot's cap.
    let store = &mut world.context().entities;
    store.tnt_ticked += 1;
    if store.tnt_ticked > MAX_TNT_PER_TICK {
        return;
    }
    let Some((base, tnt)) = tnt_mut(world, id) else {
        return;
    };
    if !base.is_alive() {
        return;
    }
    // The synched block state follows the record (summoned or loaded TNT).
    if tnt.block_state != tnt_block() || base.data.get(DATA_BLOCK_STATE).is_some() {
        base.data
            .set(DATA_BLOCK_STATE, DataValue::Int(i32::from(tnt.block_state)));
    }
    // 2. Gravity, the move and the contact pass.
    let facts = movement::MoveFacts::for_kind(movement::MotionKind::PrimedTnt, base.no_gravity);
    base.motion.y -= facts.gravity;
    let motion = base.motion;
    let mut state = std::mem::take(&mut base.physics);
    movement::move_with(
        world,
        id,
        &mut state,
        &facts,
        movement::MoverType::SelfMove,
        motion,
    );
    let Some((base, _)) = tnt_mut(world, id) else {
        return;
    };
    base.physics = state;
    if base.horizontal_collision || base.vertical_collision {
        base.requires_precise_position = true;
    }
    let (old_pos, pos) = (base.old_pos, base.pos);
    let movements: Vec<(Vec3, Vec3)> = base
        .physics
        .take_movements(old_pos, pos)
        .into_iter()
        .map(|m| (m.from, m.to))
        .collect();
    inside::apply_effects_from_blocks(world, EntityRef::Stored(id), &movements);
    // 3. Drag and ground damping; 4. the fuse.
    let Some((base, tnt)) = tnt_mut(world, id) else {
        return;
    };
    if !base.is_alive() {
        return;
    }
    let drag = f64::from(facts.air_drag);
    base.motion = Vec3::new(
        base.motion.x * drag,
        base.motion.y * drag,
        base.motion.z * drag,
    );
    if base.on_ground {
        base.motion = Vec3::new(
            base.motion.x * 0.7,
            base.motion.y * -0.5,
            base.motion.z * 0.7,
        );
    }
    let fuse = tnt.fuse - 1;
    set_fuse(base, tnt, fuse);
    if fuse <= 0 {
        let centre = Vec3::new(
            base.pos.x,
            base.pos.y + f64::from(base.height) * CENTRE_RAISE,
            base.pos.z,
        );
        let radius = tnt.explosion_power;
        let used_portal = tnt.used_portal;
        let feet = base.pos;
        let interaction = explosion::tnt_interaction(&world.context_ref().rules);
        let mut params = ExplosionParams {
            center: centre,
            radius,
            fire: false,
            interaction,
            source: Some(EntityRef::Stored(id)),
            damage_source: None,
            damage: if used_portal {
                crate::world::explosion::ExplosionDamage::USED_PORTAL
            } else {
                crate::world::explosion::ExplosionDamage::DEFAULT
            },
            particles: crate::world::explosion::ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: None,
        };
        params.damage_source = Some(damage_source(world.as_dyn(), &params, feet));
        explosion::explode(world, params);
        super::remove_entity(world, id, RemovalReason::Discarded);
    } else {
        fluid::update_fluid_state(world, EntityRef::Stored(id));
    }
}

/// The TNT's explosion damage source (`damageSources().explosion(this)`) carrying the TNT's
/// feet as its position: vanilla's `getSourcePosition` falls back to the direct entity's
/// position, but the TNT leaves the store before a player's hurt is drained, so the shield's
/// blocking angle (B42) reads the position from the source itself. `damage_event` still sends
/// no position (an entity stands behind the source), and explosions have no hurt knockback.
fn damage_source(world: &dyn BlockWorld, params: &ExplosionParams, feet: Vec3) -> DamageSource {
    let mut source = explosion::damage_source(world, params);
    source.position = Some(feet);
    source
}

#[cfg(test)]
mod tests;
