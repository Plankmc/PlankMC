//! `minecraft:fishing_bobber`: the fishing hook (`FishingHook`) and the rod's two halves, the
//! cast ([`cast`]) and the reel-in ([`retrieve`]).
//!
//! The hook is not saved (`serializable: false`) and is not a `/summon` type; it exists while
//! its player owner holds a fishing rod within 32 blocks.
//!
//! # The cast (`new FishingHook(player, level, luck, lureSpeed)`)
//!
//! The hook starts at the player's eyes, 0.3 blocks behind them along the facing direction
//! (`x - sin(-yaw - pi) * 0.3`), and flies along `(-sin, clamp(-(sinP / -cosP), -5, 5), -cos)`
//! scaled by `0.6 / length` plus three `triangle(0.5, 0.0103365)` draws (one per axis, after
//! the UUID), with the rotation of that motion. `luck` is the rod's Luck of the Sea level and
//! `lure_speed` its Lure level times 5 times 20 (`getFishingTimeReduction * 20`).
//!
//! # The tick (`FishingHook.tick`)
//!
//! After `Projectile.tick`'s latch and the base tick: no player owner, or an owner who cannot
//! interact, holds no rod in either hand or is more than 32 blocks away discards the hook
//! (`shouldStopFishing`); a hook on the ground for 1200 ticks is discarded. Then by state:
//!
//! * **Flying**: hooked on an entity (stops, [`HookState::HookedInEntity`]); in water (motion
//!   times `(0.3, 0.2, 0.3)`, [`HookState::Bobbing`]); otherwise the hit test along the motion
//!   (blocks, and entities that can be hit plus alive item entities), a block hit shortening
//!   the motion to the hit, an entity hit hooking it.
//! * **Hooked in entity**: follows the entity at 0.8 of its height, or lets go (Flying) when it
//!   left the level.
//! * **Bobbing**: the buoyancy `y + dy - blockY - liquidHeight` (nudged by 0.1 below 0.01),
//!   the open-water flag, the out-of-water count (10 ticks make the hook not open water), and
//!   in water `catching_fish` and, while a fish bites, the extra downward pulls from the
//!   synchronised random (26.3: seeded with the UUID's low bits xor the game time at every
//!   tick's start; 26.4: one stream seeded 0 at the cast and reseeded only before the drift).
//!
//! Then gravity 0.03 unless in water, on the ground or hooked, the move with collisions, the
//! block contact pass, the rotation, the stop of a flying hook that touched ground or a wall,
//! and the drag 0.92.
//!
//! # Fishing (`catchingFish`)
//!
//! Each in-water tick the fishing speed is 1, plus 1 with chance 0.25 in rain and minus 1 with
//! chance 0.5 without sky light (two `nextFloat` draws, the second only matters under a roof).
//! A bite runs through `nibble` (20-40 ticks, the hook dips), `timeUntilHooked` (20-80 ticks of
//! a fish approaching along `fishAngle` with bubble and fishing particles, then the splash and
//! the bite) and `timeUntilLured` (Paper's 100-600 ticks minus Lure; splash particles tease
//! with a growing chance). Paper's defaults are the constants of
//! [`crate::world::paper_defaults`].
//!
//! # The reel-in (`retrieve`)
//!
//! A hooked entity is pulled toward the player by a tenth of the distance (the client pulls
//! its own player: entity event 31), the `fishing_rod_hooked` trigger fires and the rod loses 3
//! (an item) or 5 durability; otherwise a bite (`nibble > 0`) rolls `gameplay/fishing` with the
//! hook as `this`, luck `hook luck + player luck`, and each stack becomes an item entity thrown
//! at the player (`d * 0.1`, lifted by `sqrt(sqrt(|d|)) * 0.08`) with one experience orb of
//! 1 to 6 at the player and, for a fish, the `fish_caught` statistic; the rod loses 1. A hook
//! on the ground costs 2 whatever it did. Then the hook is discarded.
//!
//! Plank leaves out Paper's `PlayerFishEvent`, the world border bounce and the server-side
//! pull of a hooked player (the client does it itself).

use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::hit::MoveHit;
use super::motion::{horizontal_distance, length, multiply, normalize, scale};
use super::shoot::{degrees, set_pitch, set_yaw, update_rotation};
use super::{Projectile, ProjectileKind, begin_tick, can_hit_entity, end_tick, get, owner};
use crate::award::{stat, trigger};
use crate::enchant::condition::{EffectContext, requirements_met};
use crate::entity::events::EntityEvent;
use crate::entity::item::{self, RANDOM_MOTION, SpawnSpec};
use crate::entity::physics::movement::{self, MoverType};
use crate::entity::physics::{fluid, inside};
use crate::entity::players::PlayerPort;
use crate::entity::{EntityKind, EntityRef, RemovalReason, add_fresh_entity, orb, remove_entity};
use crate::fluids::state::{fluid_at, fluid_state};
use crate::loot::random::RandomSource as _;
use crate::util::java_random::JavaRandom;
use crate::util::mth;
use crate::world::BlockWorld;
use crate::world::events::{Particle, SoundSource, WorldEvent};
use crate::world::paper_defaults::{FISHING_MAX_WAIT_TIME, FISHING_MIN_WAIT_TIME};

/// The entity type of the hook.
pub const TYPE: &str = "minecraft:fishing_bobber";
/// `FishingHook.GRAVITY` (a float, widened).
const GRAVITY: f32 = 0.03;
/// The drag after the move.
const INERTIA: f64 = 0.92;
/// `MAX_OUT_OF_WATER_TIME`.
const MAX_OUT_OF_WATER_TIME: i32 = 10;
/// Ticks on the ground after which the hook is discarded.
const MAX_LIFE_ON_GROUND: i32 = 1200;
/// The distance squared beyond which the owner is too far (`distanceToSqr <= 1024.0`).
const MAX_OWNER_DISTANCE_SQR: f64 = 1024.0;
/// Entity event 31 (`FISHING_ROD_REEL_IN`): the clients pull a hooked entity themselves.
pub const REEL_IN_EVENT: i8 = 31;
/// The shortest lure time once a fish approaches (`minLureTime`).
const MIN_LURE_TIME: i32 = 20;
/// The longest lure time once a fish approaches (`maxLureTime`).
const MAX_LURE_TIME: i32 = 80;
/// The sounds the hook and the rod make.
pub const THROW_SOUND: &str = "minecraft:entity.fishing_bobber.throw";
/// The reel-in sound.
pub const RETRIEVE_SOUND: &str = "minecraft:entity.fishing_bobber.retrieve";
/// The splash sound of a bite.
pub const SPLASH_SOUND: &str = "minecraft:entity.fishing_bobber.splash";
/// The rod item.
pub const ROD: &str = "minecraft:fishing_rod";

/// `FishingHook.FishHookState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HookState {
    /// `FLYING`: in the air after the cast.
    #[default]
    Flying,
    /// `HOOKED_IN_ENTITY`: following an entity it hit.
    HookedInEntity,
    /// `BOBBING`: floating in water.
    Bobbing,
}

/// `FishingHook`'s fields.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FishingHookState {
    /// `currentState`.
    pub state: HookState,
    /// `hookedIn` (synched index 8 as the entity id plus one).
    pub hooked_in: Option<EntityRef>,
    /// `biting` (synched index 9).
    pub biting: bool,
    /// `outOfWaterTime`.
    pub out_of_water_time: i32,
    /// `life`: ticks on the ground.
    pub life: i32,
    /// `nibble`: ticks a fish bites for.
    pub nibble: i32,
    /// `timeUntilLured`.
    pub time_until_lured: i32,
    /// `timeUntilHooked`.
    pub time_until_hooked: i32,
    /// `fishAngle`: the direction the fish comes from, in degrees.
    pub fish_angle: f32,
    /// `openWater`.
    pub open_water: bool,
    /// `luck`: the rod's Luck of the Sea level.
    pub luck: i32,
    /// `lureSpeed`: ticks off the wait, from Lure.
    pub lure_speed: i32,
    /// The synchronised random's 48-bit state, kept across ticks (26.4's stream, seeded 0 at
    /// the cast; 26.3 reseeds it every tick and ignores this).
    pub sync_state: i64,
}

impl Default for FishingHookState {
    fn default() -> Self {
        Self {
            state: HookState::Flying,
            hooked_in: None,
            biting: false,
            out_of_water_time: 0,
            life: 0,
            nibble: 0,
            time_until_lured: 0,
            time_until_hooked: 0,
            fish_angle: 0.0,
            open_water: true,
            luck: 0,
            lure_speed: 0,
            sync_state: JavaRandom::new(0).state(),
        }
    }
}

/// What the cast reads about the player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caster {
    /// The player's entity id.
    pub entity_id: i32,
    /// The player's UUID (the owner).
    pub uuid: u128,
    /// The feet position.
    pub feet: Vec3,
    /// The eye position.
    pub eyes: Vec3,
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
}

/// What the reel-in reads about the player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fisher {
    /// The player's entity id.
    pub entity_id: i32,
    /// The feet position (`getX`, `getY`, `getZ`).
    pub feet: Vec3,
    /// `getLuck()`: the luck attribute.
    pub luck: f32,
}

// =============================================================================================
// Enchantments
// =============================================================================================

/// `EnchantmentHelper.getFishingTimeReduction * 20.0F` as `(int)` (Lure: 5 per level, in
/// seconds): the ticks a bite is brought forward by.
pub fn lure_speed(rod: &ItemStack) -> i32 {
    let seconds = value_of(rod, "fishing_time_reduction").max(0.0);
    // `(int)(float * 20.0F)`: truncation.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    let ticks = (seconds * 20.0) as i32;
    ticks
}

/// `EnchantmentHelper.getFishingLuckBonus`: Luck of the Sea's level, never below 0.
pub fn luck_bonus(rod: &ItemStack) -> i32 {
    // `MutableFloat.intValue`: truncation.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    let luck = value_of(rod, "fishing_luck_bonus") as i32;
    luck.max(0)
}

/// The value effects `component` of the rod's enchantments, from 0 (`modifyFishingLuckBonus`
/// and `modifyFishingTimeReduction`).
fn value_of(rod: &ItemStack, component: &str) -> f32 {
    let mut random = JavaRandom::new(0);
    let mut value = 0.0_f32;
    for (enchantment, level) in crate::enchant::item_enchantments(rod) {
        let ctx = EffectContext::item(level, rod);
        for effect in enchantment.values(component) {
            if requirements_met(effect.requirements.as_ref(), &ctx, &mut random) {
                value = effect.effect.process(level, &mut random, value);
            }
        }
    }
    value
}

// =============================================================================================
// Access
// =============================================================================================

/// The hook's fields of record `id`.
pub fn state(world: &dyn BlockWorld, id: i32) -> Option<&FishingHookState> {
    match &get(world, id)?.kind {
        ProjectileKind::FishingHook(hook) => Some(hook),
        _ => None,
    }
}

/// The hook's fields of record `id`, mutable.
fn state_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut FishingHookState> {
    match &mut super::get_mut(world, id)?.kind {
        ProjectileKind::FishingHook(hook) => Some(hook),
        _ => None,
    }
}

/// `Player.fishing`: the live hook the player with UUID `owner` has out, if any.
pub fn hook_of(world: &dyn BlockWorld, owner: u128) -> Option<i32> {
    world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            entity.base.is_alive()
                && matches!(&entity.kind, EntityKind::Projectile(projectile)
                    if projectile.common.owner == Some(owner)
                        && matches!(projectile.kind, ProjectileKind::FishingHook(_)))
        })
        .map(crate::entity::Entity::id)
}

/// The entity random.
fn random(world: &mut dyn BlockWorld) -> &mut JavaRandom {
    &mut world.context().entity_random
}

/// `Mth.nextFloat(random, min, max)`.
fn next_float_between(random: &mut JavaRandom, min: f32, max: f32) -> f32 {
    if min >= max {
        min
    } else {
        random.next_float() * (max - min) + min
    }
}

/// Whether record `id` is still in the level.
fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.is_alive())
}

/// `Mth.floor` of a coordinate, saturating like Java.
#[allow(clippy::cast_possible_truncation)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

/// `blockPosition()`: the block containing `pos`.
fn block_of(pos: Vec3) -> BlockPos {
    BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z))
}

fn discard(world: &mut dyn BlockWorld, id: i32) {
    remove_entity(world, id, RemovalReason::Discarded);
}

// =============================================================================================
// The cast
// =============================================================================================

/// `new FishingHook(player, level, luck, lureSpeed)` added to the level: see the module
/// documentation. The hook's id.
pub fn cast(world: &mut dyn BlockWorld, caster: &Caster, rod: &ItemStack) -> Option<i32> {
    let luck = luck_bonus(rod);
    let lure = lure_speed(rod);
    let mut entity =
        crate::interaction::shoot::fresh_projectile(world, TYPE, caster.feet, caster.uuid)?;
    if let EntityKind::Projectile(projectile) = &mut entity.kind {
        projectile.kind = ProjectileKind::FishingHook(FishingHookState {
            luck: luck.max(0),
            lure_speed: lure.max(0),
            ..FishingHookState::default()
        });
    }
    let radians = std::f32::consts::PI / 180.0;
    let pi = std::f32::consts::PI;
    let y_cos = mth::cos(f64::from(-caster.yaw * radians - pi));
    let y_sin = mth::sin(f64::from(-caster.yaw * radians - pi));
    let x_cos = -mth::cos(f64::from(-caster.pitch * radians));
    let x_sin = mth::sin(f64::from(-caster.pitch * radians));
    let start = Vec3::new(
        caster.feet.x - f64::from(y_sin) * 0.3,
        caster.eyes.y,
        caster.feet.z - f64::from(y_cos) * 0.3,
    );
    let movement = Vec3::new(
        -f64::from(y_sin),
        f64::from((-(x_sin / x_cos)).clamp(-5.0, 5.0)),
        -f64::from(y_cos),
    );
    let dist = length(movement);
    let random = &mut world.context().entity_random;
    let factors = Vec3::new(
        0.6 / dist + random.triangle(0.5, 0.010_336_5),
        0.6 / dist + random.triangle(0.5, 0.010_336_5),
        0.6 / dist + random.triangle(0.5, 0.010_336_5),
    );
    let movement = multiply(movement, factors);
    let base = &mut entity.base;
    base.pos = start;
    base.old_pos = start;
    base.motion = movement;
    set_yaw(base, degrees(mth::atan2(movement.x, movement.z)));
    set_pitch(
        base,
        degrees(mth::atan2(movement.y, horizontal_distance(movement))),
    );
    base.old_yaw = base.yaw;
    base.old_pitch = base.pitch;
    Some(add_fresh_entity(world, entity))
}

// =============================================================================================
// The tick
// =============================================================================================

/// One hook tick (`FishingHook.tick`); see the module documentation.
#[allow(clippy::too_many_lines, reason = "vanilla's tick, state by state")]
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    if state(world.as_dyn(), id).is_none() {
        return;
    }
    // The synchronised random's seed (`uuid.leastSignificantBits ^ gameTime`): 26.3 seeds it
    // at every tick's start; 26.4 keeps the stream seeded 0 at the cast and reseeds it only
    // before the bite drift in [`bob`], so the persisted state is loaded here.
    let Some(uuid) = world.context_ref().entities.get(id).map(|e| e.base.uuid) else {
        return;
    };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the low 64 bits of the UUID"
    )]
    let least = (uuid as u64).cast_signed();
    let seed = least ^ world.game_time();
    let is_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    let mut sync = if is_26_4 {
        JavaRandom::from_state(
            state(world.as_dyn(), id)
                .map_or_else(|| JavaRandom::new(0).state(), |hook| hook.sync_state),
        )
    } else {
        JavaRandom::new(seed)
    };
    // `Projectile.tick`'s latch, then `Entity.tick`.
    begin_tick(world, players, id);
    let heights = fluid::update_fluid_state(world, EntityRef::Stored(id));
    inside::base_tick_stored(world, id, heights.in_lava);
    end_tick(world, id);
    if !alive(world.as_dyn(), id) {
        return;
    }
    let owner = owner(world.as_dyn(), players, id);
    let Some(EntityRef::Player(player)) = owner else {
        discard(world, id);
        return;
    };
    if should_stop_fishing(world, id, player) {
        return;
    }
    let (on_ground, pos) = match world.context_ref().entities.get(id) {
        Some(entity) => (entity.base.on_ground, entity.base.pos),
        None => return,
    };
    if on_ground {
        let Some(hook) = state_mut(world, id) else {
            return;
        };
        hook.life += 1;
        if hook.life >= MAX_LIFE_ON_GROUND {
            discard(world, id);
            return;
        }
    } else if let Some(hook) = state_mut(world, id) {
        hook.life = 0;
    }
    let block_pos = block_of(pos);
    let fluid = fluid_at(world.as_dyn(), block_pos);
    let liquid_height = if fluid.is_water() {
        fluid.height(world.as_dyn(), block_pos)
    } else {
        0.0
    };
    let in_water = liquid_height > 0.0;
    let current = match state(world.as_dyn(), id) {
        Some(hook) => *hook,
        None => return,
    };
    if current.state == HookState::Flying {
        if current.hooked_in.is_some() {
            set_motion(world, id, Vec3::ZERO);
            if let Some(hook) = state_mut(world, id) {
                hook.state = HookState::HookedInEntity;
            }
            return;
        }
        if in_water {
            if let Some(entity) = world.context().entities.get_mut(id) {
                entity.base.motion = multiply(entity.base.motion, Vec3::new(0.3, 0.2, 0.3));
            }
            if let Some(hook) = state_mut(world, id) {
                hook.state = HookState::Bobbing;
            }
            return;
        }
        check_collision(world, players, id);
        if !alive(world.as_dyn(), id) {
            return;
        }
    } else {
        if current.state == HookState::HookedInEntity {
            follow_hooked(world, id, current.hooked_in);
            return;
        }
        if current.state == HookState::Bobbing {
            bob(
                world,
                id,
                block_pos,
                liquid_height,
                in_water,
                &mut sync,
                seed,
            );
            if is_26_4 && let Some(hook) = state_mut(world, id) {
                hook.sync_state = sync.state();
            }
            if !alive(world.as_dyn(), id) {
                return;
            }
        }
    }
    let hooked = state(world.as_dyn(), id).is_some_and(|hook| hook.hooked_in.is_some());
    let motion = match world.context_ref().entities.get(id) {
        Some(entity) => entity.base.motion,
        None => return,
    };
    let airborne = world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| !entity.base.on_ground);
    if !fluid.is_water() && airborne && !hooked {
        set_motion(
            world,
            id,
            super::motion::add_delta_movement(motion, Vec3::new(0.0, -f64::from(GRAVITY), 0.0)),
        );
    }
    let motion = match world.context_ref().entities.get(id) {
        Some(entity) => entity.base.motion,
        None => return,
    };
    movement::move_entity(world, id, MoverType::SelfMove, motion);
    inside::apply_recorded_effects(world, id);
    if !alive(world.as_dyn(), id) {
        return;
    }
    let flying = state(world.as_dyn(), id).is_some_and(|hook| hook.state == HookState::Flying);
    if let Some(entity) = world.context().entities.get_mut(id) {
        update_rotation(&mut entity.base);
        if flying && (entity.base.on_ground || entity.base.horizontal_collision) {
            entity.base.motion = Vec3::ZERO;
        }
        entity.base.motion = scale(entity.base.motion, INERTIA);
    }
    world.context().entities.moved(id);
}

fn set_motion(world: &mut dyn BlockWorld, id: i32, motion: Vec3) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.motion = motion;
    }
}

/// `shouldStopFishing(owner)`: the owner can interact, holds a fishing rod in either hand and
/// is within 32 blocks; otherwise the hook is discarded and this is true.
fn should_stop_fishing(world: &mut dyn BlockWorld, id: i32, player: i32) -> bool {
    let rod = ItemId::from_name(ROD);
    let hook = world.context_ref().entities.get(id).map(|e| e.base.pos);
    let keeps = hook.is_some_and(|hook| {
        world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .is_some_and(|facts| {
                let holds = rod.is_some_and(|rod| facts.hands[0] == rod || facts.hands[1] == rod);
                facts.alive
                    && !facts.spectator
                    && holds
                    && hook.distance_squared(facts.feet) <= MAX_OWNER_DISTANCE_SQR
            })
    });
    if !keeps {
        discard(world, id);
    }
    !keeps
}

/// `checkCollision`: the hit along the motion (blocks, entities that can be hit and alive
/// items); a block hit shortens the motion to the hit point, an entity hit hooks the entity.
fn check_collision(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let (pos, motion, bounds, margin) = (
        entity.base.pos,
        entity.base.motion,
        entity.bounding_box(),
        super::hit::margin(entity.base.tick_count),
    );
    let found = {
        let view = world.as_dyn();
        let port: &dyn PlayerPort = players;
        super::hit::hit_on_move_vector(view, pos, motion, &bounds, margin, &|target| {
            can_hit_entity(view, port, id, target) || is_alive_item(view, target)
        })
    };
    let Some(found) = found else {
        return;
    };
    if !super::throwable::hit_target(world, players, id, &found, false) {
        return;
    }
    match found {
        MoveHit::Entity(hit) => set_hooked(world, id, Some(hit.entity)),
        MoveHit::Block(block) => {
            let Some(entity) = world.context_ref().entities.get(id) else {
                return;
            };
            let distance = block.hit.location.distance_squared(entity.base.pos).sqrt();
            let motion = scale(normalize(entity.base.motion), distance);
            set_motion(world, id, motion);
        }
    }
    // The base `Projectile.onHit` landing post, after the hook's reaction.
    super::hurting::land_event(world, id, &found);
}

/// `entity.isAlive() && entity instanceof ItemEntity`.
fn is_alive_item(world: &dyn BlockWorld, target: EntityRef) -> bool {
    match target {
        EntityRef::Stored(id) => world.context_ref().entities.get(id).is_some_and(|entity| {
            entity.base.is_alive() && matches!(entity.kind, EntityKind::Item(_))
        }),
        EntityRef::Player(_) => false,
    }
}

/// `setHookedEntity`.
fn set_hooked(world: &mut dyn BlockWorld, id: i32, hooked: Option<EntityRef>) {
    if let Some(hook) = state_mut(world, id) {
        hook.hooked_in = hooked;
    }
}

/// The position and height of a hooked entity that is still in the level and can interact
/// with it (`!isRemoved() && canInteractWithLevel()`): a player's facts, a record's.
fn hooked_body(world: &dyn BlockWorld, hooked: EntityRef) -> Option<(Vec3, f64)> {
    match hooked {
        EntityRef::Player(player) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .filter(|facts| facts.alive && !facts.spectator)
            .map(|facts| (facts.feet, facts.bounding_box[4] - facts.bounding_box[1])),
        EntityRef::Stored(record) => world
            .context_ref()
            .entities
            .get(record)
            .filter(|entity| entity.base.is_alive())
            .map(|entity| (entity.base.pos, f64::from(entity.base.height))),
    }
}

/// The `HOOKED_IN_ENTITY` tick: the hook follows the entity at 0.8 of its height; one that
/// left lets go.
fn follow_hooked(world: &mut dyn BlockWorld, id: i32, hooked: Option<EntityRef>) {
    let Some(hooked) = hooked else {
        return;
    };
    if let Some((pos, height)) = hooked_body(world.as_dyn(), hooked) {
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.pos = Vec3::new(pos.x, pos.y + height * 0.8, pos.z);
        }
        world.context().entities.moved(id);
    } else {
        set_hooked(world, id, None);
        if let Some(hook) = state_mut(world, id) {
            hook.state = HookState::Flying;
        }
    }
}

/// The `BOBBING` part of the tick: the buoyancy, the open-water flag, the out-of-water count
/// and, in water, the bite's extra pulls and [`catching_fish`].
fn bob(
    world: &mut dyn BlockWorld,
    id: i32,
    block_pos: BlockPos,
    liquid_height: f32,
    in_water: bool,
    sync: &mut JavaRandom,
    seed: i64,
) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let (pos, movement) = (entity.base.pos, entity.base.motion);
    let mut force = pos.y + movement.y - f64::from(block_pos.y) - f64::from(liquid_height);
    if force.abs() < 0.01 {
        // `Math.signum`: 0 stays 0.
        let sign = if force == 0.0 { 0.0 } else { force.signum() };
        force += sign * 0.1;
    }
    let lift = random(world).next_float();
    set_motion(
        world,
        id,
        Vec3::new(
            movement.x * 0.9,
            movement.y - force * f64::from(lift) * 0.2,
            movement.z * 0.9,
        ),
    );
    let Some(hook) = state(world.as_dyn(), id).copied() else {
        return;
    };
    let open_water = if hook.nibble <= 0 && hook.time_until_hooked <= 0 {
        true
    } else {
        hook.open_water
            && hook.out_of_water_time < MAX_OUT_OF_WATER_TIME
            && calculate_open_water(world.as_dyn(), block_pos)
    };
    if let Some(hook) = state_mut(world, id) {
        hook.open_water = open_water;
    }
    if in_water {
        if let Some(hook) = state_mut(world, id) {
            hook.out_of_water_time = (hook.out_of_water_time - 1).max(0);
        }
        if hook.biting {
            // 26.4: `setSynchronizedRandomSeed` reseeds the stream right before the drift.
            if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
                sync.set_seed(seed);
            }
            let first = sync.next_float();
            let second = sync.next_float();
            if let Some(entity) = world.context().entities.get_mut(id) {
                entity.base.motion = super::motion::add_delta_movement(
                    entity.base.motion,
                    Vec3::new(0.0, -0.1 * f64::from(first) * f64::from(second), 0.0),
                );
            }
        }
        catching_fish(world, id, block_pos, sync);
    } else if let Some(hook) = state_mut(world, id) {
        hook.out_of_water_time = (hook.out_of_water_time + 1).min(MAX_OUT_OF_WATER_TIME);
    }
}

// =============================================================================================
// Open water
// =============================================================================================

/// `FishingHook.OpenWaterType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenWaterType {
    AboveWater,
    InsideWater,
    Invalid,
}

/// `calculateOpenWater(blockPos)`: four 5 by 5 layers from one below the hook to two above
/// it must be water sources (a layer of only water or lily pad-free air), with no water above
/// air: a layer of air may not follow water, and the first layer may not be air.
pub fn calculate_open_water(world: &dyn BlockWorld, block_pos: BlockPos) -> bool {
    let mut previous = OpenWaterType::Invalid;
    for y in -1..=2 {
        let layer = open_water_type_for_area(world, block_pos, y);
        match layer {
            OpenWaterType::AboveWater => {
                if previous == OpenWaterType::Invalid {
                    return false;
                }
            }
            OpenWaterType::InsideWater => {
                if previous == OpenWaterType::AboveWater {
                    return false;
                }
            }
            OpenWaterType::Invalid => return false,
        }
        previous = layer;
    }
    true
}

/// `getOpenWaterTypeForArea` over `(-2, y, -2)` to `(2, y, 2)`: the blocks' common type, or
/// invalid when they differ.
fn open_water_type_for_area(world: &dyn BlockWorld, block_pos: BlockPos, dy: i32) -> OpenWaterType {
    let mut common: Option<OpenWaterType> = None;
    for dx in -2..=2 {
        for dz in -2..=2 {
            let pos = BlockPos::new(block_pos.x + dx, block_pos.y + dy, block_pos.z + dz);
            let kind = open_water_type_for_block(world, pos);
            common = Some(match common {
                None => kind,
                Some(previous) if previous == kind => kind,
                Some(_) => OpenWaterType::Invalid,
            });
        }
    }
    common.unwrap_or(OpenWaterType::Invalid)
}

/// `getOpenWaterTypeForBlock`: air and lily pads are above water, a water source without a
/// collision shape is inside it, everything else is invalid.
fn open_water_type_for_block(world: &dyn BlockWorld, pos: BlockPos) -> OpenWaterType {
    let state = world.state(pos);
    if crate::blocks::families::state::is_air(state)
        || crate::blocks::families::state::name(state) == "minecraft:lily_pad"
    {
        return OpenWaterType::AboveWater;
    }
    let fluid = fluid_state(state);
    if fluid.is_water()
        && fluid.is_source()
        && crate::blocks::support::collision_shape(state).is_empty()
    {
        OpenWaterType::InsideWater
    } else {
        OpenWaterType::Invalid
    }
}

// =============================================================================================
// Fishing
// =============================================================================================

/// A particle at `pos` for the players around (`ServerLevel.sendParticles` with one speed).
fn particles(
    world: &mut dyn BlockWorld,
    particle: &str,
    pos: [f64; 3],
    dist: [f32; 3],
    speed: f32,
    count: i32,
) {
    let id = plank_data::registry::static_registry("minecraft:particle_type")
        .and_then(|registry| registry.id_of(particle))
        .unwrap_or(0);
    world.context().events.push(WorldEvent::Particles {
        particle: Particle::Simple(id),
        override_limiter: false,
        always_show: false,
        pos,
        dist,
        max_speed: [speed; 3],
        count,
    });
}

/// Whether the block containing `(x, y, z)` is the water block (`is(Blocks.WATER)`).
fn is_water_block(world: &dyn BlockWorld, x: f64, y: f64, z: f64) -> bool {
    let pos = BlockPos::new(floor(x), floor(y), floor(z));
    // 26.3 asks for a water block there; 26.4 for water fluid (`Fluids.WATER`), so a
    // waterlogged block counts too.
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        fluid_at(world, pos).is_water()
    } else {
        crate::blocks::families::state::name(world.state(pos)) == "minecraft:water"
    }
}

/// `Entity.playSound` of the hook (NEUTRAL, at its position, unless silent).
fn play_sound(world: &mut dyn BlockWorld, id: i32, name: &str, volume: f32, pitch: f32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if entity.base.silent {
        return;
    }
    let pos = entity.base.pos;
    crate::interaction::shoot::sound_at(world, name, SoundSource::Neutral, pos, volume, pitch);
}

/// `setBiting`: the synched flag and, when a fish starts biting, the dip of
/// `onSyncedDataUpdated` (`-0.4 * nextFloat(0.6, 1.0)` of the synchronised random).
fn set_biting(world: &mut dyn BlockWorld, id: i32, biting: bool, sync: &mut JavaRandom) {
    if let Some(hook) = state_mut(world, id) {
        hook.biting = biting;
    }
    if biting {
        let dip = -0.4_f32 * next_float_between(sync, 0.6, 1.0);
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.motion.y = f64::from(dip);
        }
    }
}

/// Degrees to radians, as a float.
const RADIANS: f32 = std::f32::consts::PI / 180.0;

/// The ticks one update takes off the waits: rain on the hook may add one, a roofed hook may
/// lose one. Both rolls are drawn every time, the rain's first.
fn fishing_speed(world: &mut dyn BlockWorld, block_pos: BlockPos) -> i32 {
    let above = BlockPos::new(block_pos.x, block_pos.y + 1, block_pos.z);
    let mut speed = 1;
    if random(world).next_float() < 0.25
        && crate::world::weather::is_raining_at(world.as_dyn(), above)
    {
        speed += 1;
    }
    if random(world).next_float() < 0.5
        && crate::world::light::sky_light(world.as_dyn(), above) < crate::world::light::MAX_LIGHT
    {
        speed -= 1;
    }
    speed
}

/// One tick of a fish on the line: when its time is up it lets go and both waits start over.
fn count_down_bite(world: &mut dyn BlockWorld, id: i32, nibble: i32, sync: &mut JavaRandom) {
    let left = nibble - 1;
    let lets_go = left <= 0;
    if let Some(hook) = state_mut(world, id) {
        hook.nibble = left;
        if lets_go {
            hook.time_until_lured = 0;
            hook.time_until_hooked = 0;
        }
    }
    if lets_go {
        set_biting(world, id, false, sync);
    }
}

/// The wake of a fish still `ticks_left` away from a hook at `pos`, heading `fish_angle`
/// degrees: nothing unless it swims in water.
fn show_wake(world: &mut dyn BlockWorld, pos: Vec3, fish_angle: f32, ticks_left: i32) {
    let angle = fish_angle * RADIANS;
    let angle_sin = mth::sin(f64::from(angle));
    let angle_cos = mth::cos(f64::from(angle));
    #[allow(clippy::cast_precision_loss, reason = "a tick count as a float")]
    let distance = ticks_left as f32;
    let at = [
        pos.x + f64::from(angle_sin * distance * 0.1_f32),
        f64::from(floor(pos.y)) + 1.0,
        pos.z + f64::from(angle_cos * distance * 0.1_f32),
    ];
    let [x, y, z] = at;
    if !is_water_block(world.as_dyn(), x, y - 1.0, z) {
        return;
    }
    if random(world).next_float() < 0.15 {
        let below = [x, y - f64::from(0.1_f32), z];
        let drift = [angle_sin, 0.1, angle_cos];
        particles(world, "minecraft:bubble", below, drift, 0.0, 1);
    }
    let across_x = angle_cos * 0.04_f32;
    let along_z = angle_sin * 0.04_f32;
    // One spray to each side of the fish's course.
    for spray in [[across_x, 0.01, -along_z], [-across_x, 0.01, along_z]] {
        particles(world, "minecraft:fishing", at, spray, 1.0, 0);
    }
}

/// The fish takes the hook at `pos`, `width` wide: the splash, its particles, how long it
/// will stay, and the dip.
fn start_bite(world: &mut dyn BlockWorld, id: i32, pos: Vec3, width: f32, sync: &mut JavaRandom) {
    let first = random(world).next_float();
    let second = random(world).next_float();
    play_sound(world, id, SPLASH_SOUND, 0.25, 1.0 + (first - second) * 0.4);
    let surface = [pos.x, pos.y + 0.5, pos.z];
    #[allow(clippy::cast_possible_truncation, reason = "truncated toward zero")]
    let count = (1.0_f32 + width * 20.0_f32) as i32;
    for particle in ["minecraft:bubble", "minecraft:fishing"] {
        particles(world, particle, surface, [width, 0.0, width], 0.2, count);
    }
    let stay = random(world).next_int_in_range(20, 40);
    if let Some(hook) = state_mut(world, id) {
        hook.nibble = stay;
    }
    set_biting(world, id, true, sync);
}

/// The chance of a splash showing while `lured` ticks remain: it rises as the wait runs out.
fn splash_chance(lured: i32) -> f32 {
    let (limit, step) = if lured < 20 {
        (20, 0.05_f32)
    } else if lured < 40 {
        (40, 0.02_f32)
    } else if lured < 60 {
        (60, 0.01_f32)
    } else {
        return 0.15;
    };
    #[allow(clippy::cast_precision_loss, reason = "a tick count as a float")]
    let short = (limit - lured) as f32;
    0.15_f32 + short * step
}

/// A splash at a random spot around `pos`, shown only when that spot is over water. The
/// angle is drawn before the distance.
fn tease_splash(world: &mut dyn BlockWorld, pos: Vec3) {
    let angle = next_float_between(random(world), 0.0, 360.0) * RADIANS;
    let distance = next_float_between(random(world), 25.0, 60.0);
    let x = pos.x + f64::from(mth::sin(f64::from(angle)) * distance) * 0.1;
    let y = f64::from(floor(pos.y)) + 1.0;
    let z = pos.z + f64::from(mth::cos(f64::from(angle)) * distance) * 0.1;
    if is_water_block(world.as_dyn(), x, y - 1.0, z) {
        let count = 2 + random(world).next_int(2);
        particles(
            world,
            "minecraft:splash",
            [x, y, z],
            [0.1, 0.0, 0.1],
            0.0,
            count,
        );
    }
}

/// The wait for a fish's interest, now down to `lured` ticks: maybe a splash, and at its end
/// a fish sets out toward the hook.
fn run_lure_wait(world: &mut dyn BlockWorld, id: i32, pos: Vec3, lured: i32) {
    if let Some(hook) = state_mut(world, id) {
        hook.time_until_lured = lured;
    }
    if random(world).next_float() < splash_chance(lured) {
        tease_splash(world, pos);
    }
    if lured > 0 {
        return;
    }
    let fish_angle = next_float_between(random(world), 0.0, 360.0);
    let approach = random(world).next_int_in_range(MIN_LURE_TIME, MAX_LURE_TIME);
    if let Some(hook) = state_mut(world, id) {
        hook.fish_angle = fish_angle;
        hook.time_until_hooked = approach;
    }
}

/// A new wait, shortened by the rod's `lure_speed` (Paper's `resetTimeUntilLured`). A speed
/// of the longest wait or more leaves one tick; a smaller one can use the wait up, and the
/// next update then draws again.
fn restart_lure_wait(world: &mut dyn BlockWorld, id: i32, lure_speed: i32) {
    let wait = random(world).next_int_in_range(FISHING_MIN_WAIT_TIME, FISHING_MAX_WAIT_TIME);
    let cut = if lure_speed >= FISHING_MAX_WAIT_TIME {
        wait - 1
    } else {
        lure_speed
    };
    if let Some(hook) = state_mut(world, id) {
        hook.time_until_lured = wait - cut;
    }
}

/// `catchingFish(blockPos)`: see the module documentation.
fn catching_fish(world: &mut dyn BlockWorld, id: i32, block_pos: BlockPos, sync: &mut JavaRandom) {
    let speed = fishing_speed(world, block_pos);
    let Some(hook) = state(world.as_dyn(), id).copied() else {
        return;
    };
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let (pos, width) = (entity.base.pos, entity.base.width);
    // A biting fish comes first, then an approaching one, then the wait for one.
    if hook.nibble > 0 {
        count_down_bite(world, id, hook.nibble, sync);
    } else if hook.time_until_hooked > 0 {
        let left = hook.time_until_hooked - speed;
        if let Some(hook) = state_mut(world, id) {
            hook.time_until_hooked = left;
        }
        if left > 0 {
            #[allow(clippy::cast_possible_truncation, reason = "narrowed to a float")]
            let turn = random(world).triangle(0.0, 9.188) as f32;
            let fish_angle = hook.fish_angle + turn;
            if let Some(hook) = state_mut(world, id) {
                hook.fish_angle = fish_angle;
            }
            show_wake(world, pos, fish_angle, left);
        } else {
            start_bite(world, id, pos, width, sync);
        }
    } else if hook.time_until_lured > 0 {
        run_lure_wait(world, id, pos, hook.time_until_lured - speed);
    } else {
        restart_lure_wait(world, id, hook.lure_speed);
    }
}

// =============================================================================================
// The reel-in
// =============================================================================================

/// `retrieve(rod)`: see the module documentation. The durability the rod loses; 0 for a hook
/// whose owner can no longer fish (it is discarded), which then is not reeled in.
pub fn retrieve(world: &mut dyn BlockWorld, hook_id: i32, fisher: &Fisher, rod: &ItemStack) -> i32 {
    if state(world.as_dyn(), hook_id).is_none() {
        return 0;
    }
    if should_stop_fishing(world, hook_id, fisher.entity_id) {
        return 0;
    }
    let Some(hook) = state(world.as_dyn(), hook_id).copied() else {
        return 0;
    };
    let mut damage = 0;
    if let Some(hooked) = hook.hooked_in {
        pull_entity(world, hook_id, hooked, fisher.feet);
        let entity_type = world
            .context()
            .entities
            .get(hooked.id())
            .map(|entity| entity.base.type_id)
            .and_then(crate::entity::types::type_name)
            .unwrap_or("minecraft:unknown")
            .to_owned();
        world.context().award.trigger_entity(
            fisher.entity_id,
            trigger::FISHING_ROD_HOOKED,
            &entity_type,
        );
        world
            .context()
            .events
            .entities
            .push(EntityEvent::EntityEvent {
                id: hook_id,
                event: REEL_IN_EVENT,
            });
        let item = matches!(hooked, EntityRef::Stored(record)
            if world.context_ref().entities.get(record)
                .is_some_and(|entity| matches!(entity.kind, EntityKind::Item(_))));
        damage = if item { 3 } else { 5 };
    } else if hook.nibble > 0 {
        catch(world, hook_id, &hook, fisher, rod);
        damage = 1;
    }
    if world
        .context_ref()
        .entities
        .get(hook_id)
        .is_some_and(|entity| entity.base.on_ground)
    {
        damage = 2;
    }
    discard(world, hook_id);
    damage
}

/// `pullEntity(entity)`: a tenth of the way to the player is added to the entity's motion
/// (a player's own client does it for them: nothing is applied to the player here).
fn pull_entity(world: &mut dyn BlockWorld, hook_id: i32, hooked: EntityRef, owner: Vec3) {
    let EntityRef::Stored(record) = hooked else {
        return;
    };
    let Some(hook_pos) = world
        .context_ref()
        .entities
        .get(hook_id)
        .map(|e| e.base.pos)
    else {
        return;
    };
    let delta = scale(
        Vec3::new(
            owner.x - hook_pos.x,
            owner.y - hook_pos.y,
            owner.z - hook_pos.z,
        ),
        0.1,
    );
    if let Some(entity) = world.context().entities.get_mut(record) {
        entity.base.motion = super::motion::add_delta_movement(entity.base.motion, delta);
    }
}

/// A bite's loot: `gameplay/fishing` rolled for the hook, each stack thrown at the player
/// with an orb at the player and the fish statistic.
fn catch(
    world: &mut dyn BlockWorld,
    hook_id: i32,
    hook: &FishingHookState,
    fisher: &Fisher,
    rod: &ItemStack,
) {
    let Some(pos) = world
        .context_ref()
        .entities
        .get(hook_id)
        .map(|e| e.base.pos)
    else {
        return;
    };
    let Some(mut facts) =
        crate::enchant::location::facts_from_world(world.as_dyn(), EntityRef::Stored(hook_id))
    else {
        return;
    };
    facts.fishing_open_water = Some(hook.open_water);
    #[allow(clippy::cast_precision_loss, reason = "vanilla's int plus float luck")]
    let luck = hook.luck as f32 + fisher.luck;
    let params = crate::loot::eval::EntityRoll {
        this: &facts,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
        attacking_player: None,
    };
    let origin = block_of(pos);
    let items = crate::loot::entity::roll_with_tool(
        world,
        crate::loot::fishing::FISHING_TABLE,
        0,
        &params,
        origin,
        luck,
        Some(rod),
    );
    if items.is_empty() {
        world.context().award.trigger_item(
            fisher.entity_id,
            trigger::FISHING_ROD_HOOKED,
            &ItemStack::EMPTY,
        );
    } else {
        for stack in &items {
            world.context().award.trigger_item(
                fisher.entity_id,
                trigger::FISHING_ROD_HOOKED,
                stack,
            );
        }
    }
    let fishes = plank_data::tags::registry_tag("minecraft:item", "minecraft:fishes");
    for stack in items {
        let is_fish = !stack.is_empty()
            && fishes.is_some_and(|tag| tag.contains(u32::from(stack.item().raw())));
        let xa = fisher.feet.x - pos.x;
        let ya = fisher.feet.y - pos.y;
        let za = fisher.feet.z - pos.z;
        let spec = SpawnSpec {
            pos: [pos.x, pos.y, pos.z],
            motion: RANDOM_MOTION,
            // The official constructor sets none.
            pickup_delay: 0,
            thrower: None,
        };
        if let Some(entity) = item::spawn(world, stack, &spec)
            && let Some(record) = world.context().entities.get_mut(entity)
        {
            record.base.motion = Vec3::new(
                xa * 0.1,
                ya * 0.1 + (xa * xa + ya * ya + za * za).sqrt().sqrt() * 0.08,
                za * 0.1,
            );
        }
        let experience = random(world).next_int(6) + 1;
        orb::add_one(
            world,
            Vec3::new(fisher.feet.x, fisher.feet.y + 0.5, fisher.feet.z + 0.5),
            experience,
        );
        if is_fish {
            world
                .context()
                .award
                .award_stat(fisher.entity_id, stat::FISH_CAUGHT, 1);
        }
    }
}

impl Projectile {
    /// A fresh fishing hook record (no owner).
    pub fn fishing_hook() -> Self {
        Self {
            common: super::ProjectileCommon::default(),
            kind: ProjectileKind::FishingHook(FishingHookState::default()),
        }
    }
}

#[cfg(test)]
mod tests;
