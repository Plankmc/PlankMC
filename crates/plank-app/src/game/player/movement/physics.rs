//! The player's server-side physics for the move handler (M10 design D42): a read-only
//! [`BlockWorld`] over the loaded chunks, the player's box per pose, its collision context,
//! `Entity.move` for a player (the client's move, `MoverType.PLAYER`, and the server's own
//! travel, `MoverType.SELF`), Paper's "new collision" test and the server-side `travel` of a
//! player with no input.
//!
//! A player's movement is client-authoritative, but its server side still runs
//! `LivingEntity.aiStep`'s `travel` every tick (players simulate movement on both sides): the
//! motion falls under gravity, takes friction and drag, stops on the axes that collide and
//! bounces on slime and beds, and the travel's own move decides `verticalCollisionBelow`
//! ("stands on something", which the flying kick reads). `tickPlayer` puts the player back
//! where the tick started afterwards, so only the motion and the collision flags survive the
//! travel; Plank does not move the player at all and keeps the client's ground flag (the
//! travel's ground state lives beside it, see [`TravelState`]).
//!
//! Left out (each changes nothing a client can observe in M10): the sneaking back-off from
//! edges (`maybeBackOffFromEdge`; the client already backed off), step sounds and game events
//! of these moves, the fall-distance resets of the travel (ladders, the 8-block ray), the
//! swimming pose's travel and riptide.
//!
//! M10b (design B31, §7 Q1): a gliding player travels as `travelFallFlying` ([`travel`]): the
//! glide's motion from the look and the pitch, the move, and the `fly_into_wall` damage of a
//! sideways collision that slowed the glide ([`TravelState::wall_damage`], applied by the
//! caller); on a climbable block it travels in the air and stops gliding.

#![allow(
    clippy::float_cmp,
    clippy::neg_cmp_op_on_partial_ord,
    reason = "vanilla's exact comparisons (NaN included)"
)]

use std::cell::OnceCell;

use plank_data::shapes::Aabb;
use plank_game::blocks::families::state::{get, get_bool, in_tag, name};
use plank_game::blocks::{self, BlockBehaviour};
use plank_game::entity::EntityRef;
use plank_game::entity::physics::collide::{
    collide_entity, for_each_block_shape, moved, no_collision, strict_intersects, voxel_intersect,
};
use plank_game::entity::physics::fluid::{self, FluidHeights};
use plank_game::entity::physics::movement::{MoveFacts, block_speed_factor};
use plank_game::entity::physics::shapes::{CollisionContext, FULL_BLOCK};
use plank_game::entity::physics::support;
use plank_game::fluids::state::fluid_state;
use plank_game::world::{BlockWorld, ContainerViewer, PlayerFacts, WorldContext};
use plank_types::{BlockPos, ChunkPos, Vec3};
use plank_world::{BlockEntity, BlockWrite, Chunk, LocalPos, ScheduledTicks};

use super::super::super::chunks::ChunkManager;

/// A player's standing width and height (`Player.STANDING_DIMENSIONS`).
pub(super) const STANDING: (f32, f32) = (0.6, 1.8);
/// A crouching player's width and height (`Player.POSES`, crouching).
pub(super) const CROUCHING: (f32, f32) = (0.6, 1.5);
/// The width and height of a player swimming, crawling, gliding or spinning (`Avatar.POSES`:
/// `SWIMMING`, `FALL_FLYING`, `SPIN_ATTACK`).
const LOW: (f32, f32) = (0.6, 0.6);
/// A crouching player's eye height and a standing one's.
const EYES: (f32, f32) = (1.27, 1.62);
/// The eye height of the low poses.
const LOW_EYES: f32 = 0.4;

/// The poses of a player the server models (`Pose`; Plank has no sleeping). The pose decides
/// the player's box ([`Pose::size`]) and eye height ([`Pose::eye_height`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::game) enum Pose {
    /// `STANDING`.
    #[default]
    Standing,
    /// `CROUCHING`.
    Crouching,
    /// `SWIMMING`: swimming, or crawling where nothing taller fits.
    Swimming,
    /// `FALL_FLYING`.
    FallFlying,
    /// `SPIN_ATTACK` (Riptide).
    SpinAttack,
}

impl Pose {
    /// Width and height (`Avatar.POSES`, unscaled).
    pub(in crate::game) fn size(self) -> (f32, f32) {
        match self {
            Self::Standing => STANDING,
            Self::Crouching => CROUCHING,
            Self::Swimming | Self::FallFlying | Self::SpinAttack => LOW,
        }
    }

    /// The eye height, scaled by `scale`.
    pub(in crate::game) fn eye_height(self, scale: f64) -> f64 {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla scales as a float")]
        let scale = scale as f32;
        let eyes = match self {
            Self::Standing => EYES.1,
            Self::Crouching => EYES.0,
            Self::Swimming | Self::FallFlying | Self::SpinAttack => LOW_EYES,
        };
        f64::from(eyes * scale)
    }

    /// The protocol id (`entity_data` index 6).
    pub(in crate::game) fn id(self) -> i32 {
        use plank_protocol::packets::play::entity::pose;
        match self {
            Self::Standing => pose::STANDING,
            Self::Crouching => pose::CROUCHING,
            Self::Swimming => pose::SWIMMING,
            Self::FallFlying => pose::FALL_FLYING,
            Self::SpinAttack => pose::SPIN_ATTACK,
        }
    }
}
/// Moonrise's collision epsilon.
const EPSILON: f64 = 1.0e-7;
/// `getFluidJumpThreshold` of a player (eyes above 0.4).
const FLUID_JUMP_THRESHOLD: f64 = 0.4;

thread_local! {
    /// The rules' state the read-only view answers with: no live block entity, so a moving
    /// piston's shape comes from its block entity's NBT. One per thread, never freed.
    static EMPTY_CONTEXT: &'static WorldContext = Box::leak(Box::new(WorldContext::default()));
}

/// A read-only [`BlockWorld`] over the loaded chunks, for collision queries from the move
/// handler (which only borrows the world). Writes are refused; the players are the one
/// player asking (for the fluid scan).
pub(in crate::game) struct ChunkBlocks<'a> {
    chunks: &'a ChunkManager,
    players: Vec<PlayerFacts>,
    scratch: OnceCell<Box<WorldContext>>,
}

impl<'a> ChunkBlocks<'a> {
    /// A view over `chunks` with `player` as the level's only player.
    pub(in crate::game) fn new(chunks: &'a ChunkManager, player: Option<PlayerFacts>) -> Self {
        Self {
            chunks,
            players: player.into_iter().collect(),
            scratch: OnceCell::new(),
        }
    }

    fn chunk(&self, pos: BlockPos) -> Option<&Chunk> {
        self.chunks.get(pos.chunk())
    }
}

impl BlockWorld for ChunkBlocks<'_> {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
    }

    fn min_y(&self) -> i32 {
        self.chunks.dimension().min_y
    }

    fn height(&self) -> i32 {
        self.chunks.dimension().height
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.chunk(pos).is_some()
    }

    fn state(&self, pos: BlockPos) -> u16 {
        // `& 15` keeps 0..=15.
        #[allow(clippy::cast_sign_loss, reason = "masked to 0..=15")]
        let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
        self.chunk(pos).map_or(0, |chunk| chunk.block(x, pos.y, z))
    }

    fn write_state(&mut self, _pos: BlockPos, _state: u16) -> Option<BlockWrite> {
        None
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        self.chunk(pos)?
            .block_entities()
            .get(LocalPos::from_block(pos.x, pos.y, pos.z))
    }

    fn block_entity_mut(&mut self, _pos: BlockPos) -> Option<&mut BlockEntity> {
        None
    }

    fn block_entity_quiet_mut(&mut self, _pos: BlockPos) -> Option<&mut BlockEntity> {
        None
    }

    fn put_block_entity(&mut self, _pos: BlockPos, _entity: BlockEntity) -> Option<BlockEntity> {
        None
    }

    fn take_block_entity(&mut self, _pos: BlockPos) -> Option<BlockEntity> {
        None
    }

    fn block_changed(&mut self, _pos: BlockPos) {}

    fn obstructing(&self, _aabb: &Aabb) -> bool {
        false
    }

    fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks> {
        Some(self.chunk(pos)?.scheduled_ticks())
    }

    fn ticks_mut(&mut self, _pos: BlockPos) -> Option<&mut ScheduledTicks> {
        None
    }

    fn game_time(&self) -> i64 {
        0
    }

    fn context(&mut self) -> &mut WorldContext {
        if self.scratch.get().is_none() {
            let _ = self.scratch.set(Box::new(WorldContext::default()));
        }
        match self.scratch.get_mut() {
            Some(context) => context,
            None => unreachable!("the scratch context was just set"),
        }
    }

    fn context_ref(&self) -> &WorldContext {
        match self.scratch.get() {
            Some(context) => context,
            None => EMPTY_CONTEXT.with(|context| *context),
        }
    }

    fn behaviour(&self) -> &'static dyn BlockBehaviour {
        blocks::vanilla()
    }

    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.chunks.get(pos)
    }

    fn is_block_ticking(&self, pos: ChunkPos) -> bool {
        self.chunks.is_block_ticking(pos)
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        &[]
    }

    fn players(&self) -> &[PlayerFacts] {
        &self.players
    }
}

/// `EntityDimensions.makeBoundingBox(pos)` of a player in a pose of `size` (width, height)
/// scaled by `scale` (the `minecraft:scale` attribute), as vanilla computes it in floats.
pub(super) fn player_box(pos: Vec3, size: (f32, f32), scale: f64) -> Aabb {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla scales as a float")]
    let scale = scale as f32;
    let half = f64::from(size.0 * scale / 2.0);
    let height = f64::from(size.1 * scale);
    [
        pos.x - half,
        pos.y,
        pos.z - half,
        pos.x + half,
        pos.y + height,
        pos.z + half,
    ]
}

/// `Player.canPlayerFitWithinBlocksAndEntitiesWhen(pose)` at `pos`: the pose's box, deflated
/// by 1e-7, meets no block collision shape (`Level.noCollision`; Plank's players collide with
/// no entity).
pub(super) fn fits(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    pos: Vec3,
    pose: Pose,
    scale: f64,
) -> bool {
    let aabb = player_box(pos, pose.size(), scale);
    let deflated = [
        aabb[0] + EPSILON,
        aabb[1] + EPSILON,
        aabb[2] + EPSILON,
        aabb[3] - EPSILON,
        aabb[4] - EPSILON,
        aabb[5] - EPSILON,
    ];
    no_collision(world, &deflated, context)
}

/// `Mth.equal`: closer than 1e-5 (a float).
fn mth_equal(a: f64, b: f64) -> bool {
    (b - a).abs() < f64::from(1.0e-5_f32)
}

/// `computeModifiedFriction(friction, modifier)`: `clamp(1 − (1 − friction) × modifier, 0,
/// 1)` in floats.
fn modified_friction(friction: f32, modifier: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let modifier = modifier as f32;
    (1.0 - (1.0 - friction) * modifier).clamp(0.0, 1.0)
}

fn length_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.y * v.y + v.z * v.z
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn bottom_centre(aabb: &Aabb) -> Vec3 {
    Vec3::new(
        f64::midpoint(aabb[0], aabb[3]),
        aabb[1],
        f64::midpoint(aabb[2], aabb[5]),
    )
}

/// Paper's `hasNewCollision(oldBox, newBox)` (its replacement of
/// `isEntityCollidingWithAnythingNew`): whether a block collision shape touching `new_box`
/// (by more than 1e-7; a full block strictly) does not touch `old_box`. A chunk that is not
/// loaded collides like a solid box over the part of the searched range inside it
/// (Moonrise's `COLLIDE_WITH_UNLOADED_CHUNKS`). The world border is not checked: no player
/// reaches it.
pub(super) fn has_new_collision(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    old_box: &Aabb,
    new_box: &Aabb,
) -> bool {
    if unloaded_collision(world, old_box, new_box) {
        return true;
    }
    let mut found = false;
    for_each_block_shape(world, context, new_box, |pos, _, shape| {
        if found {
            return;
        }
        let offset = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
        let boxes: Vec<Aabb> = shape.iter().map(|b| moved(b, offset)).collect();
        let touches_new = match shape {
            [single] if *single == FULL_BLOCK => strict_intersects(new_box, &boxes[0]),
            _ => boxes.iter().any(|b| voxel_intersect(new_box, b)),
        };
        if touches_new && !boxes.iter().any(|b| voxel_intersect(old_box, b)) {
            found = true;
        }
    });
    found
}

/// The unloaded-chunk part of [`has_new_collision`]: Moonrise searches the blocks from one
/// below the box's floor to one above its ceiling on every axis.
fn unloaded_collision(world: &dyn BlockWorld, old_box: &Aabb, new_box: &Aabb) -> bool {
    let floor = |v: f64| {
        #[allow(clippy::cast_possible_truncation, reason = "clamped coordinates")]
        let f = v.floor() as i32;
        f
    };
    let min_y = world.min_y();
    let top = min_y + world.height();
    let min = [
        floor(new_box[0] - EPSILON) - 1,
        (floor(new_box[1] - EPSILON) - 1).max(min_y),
        floor(new_box[2] - EPSILON) - 1,
    ];
    let max = [
        floor(new_box[3] + EPSILON) + 1,
        (floor(new_box[4] + EPSILON) + 1).min(top - 1),
        floor(new_box[5] + EPSILON) + 1,
    ];
    if min[1] > max[1] {
        return false;
    }
    for chunk_x in (min[0] >> 4)..=(max[0] >> 4) {
        for chunk_z in (min[2] >> 4)..=(max[2] >> 4) {
            if world.chunk_at(ChunkPos::new(chunk_x, chunk_z)).is_some() {
                continue;
            }
            let x0 = min[0].max(chunk_x << 4);
            let x1 = max[0].min((chunk_x << 4) + 15);
            let z0 = min[2].max(chunk_z << 4);
            let z1 = max[2].min((chunk_z << 4) + 15);
            let region = [
                f64::from(x0),
                f64::from(min[1]),
                f64::from(z0),
                f64::from(x1 + 1),
                f64::from(max[1] + 1),
                f64::from(z1 + 1),
            ];
            if !voxel_intersect(&region, old_box) {
                return true;
            }
        }
    }
    false
}

/// What `Entity.move` needs to know about the player.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the player"
)]
pub(super) struct MoveInput {
    /// `noPhysics` (a spectator).
    pub no_physics: bool,
    /// `maxUpStep` (the `minecraft:step_height` attribute).
    pub step_height: f32,
    /// `isSuppressingBounce` (the shift key is down).
    pub suppresses_bounce: bool,
    /// `getEffectiveGravity` for the bounce.
    pub gravity: f64,
    /// `minecraft:movement_efficiency` (the block speed factor's lerp).
    pub movement_efficiency: f64,
}

/// What one `Entity.move` of the player did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MoveResult {
    /// The clipped movement.
    pub movement: Vec3,
    /// `horizontalCollision`.
    pub horizontal: bool,
    /// The vertical flags (`verticalCollision`, `verticalCollisionBelow`) when the move had a
    /// vertical part (else they keep their values); both false for `noPhysics`.
    pub vertical: Option<(bool, bool)>,
}

impl MoveResult {
    /// `verticalCollisionBelow` after the move, given its value before.
    pub fn below(&self, before: bool) -> bool {
        self.vertical.map_or(before, |(_, below)| below)
    }
}

/// `Entity.move(mover, delta)` of a player whose box is `aabb`: the stuck multiplier (which
/// zeroes the motion), [`collide_entity`] with the step-up rule (`on_ground`: the player was
/// on the ground), the collision flags, the bounce off the colliding axes and the block speed
/// factor. `motion` and `stuck` are the player's `deltaMovement` and `stuckSpeedMultiplier`.
#[allow(
    clippy::too_many_arguments,
    reason = "the move's inputs as vanilla reads them"
)]
pub(super) fn entity_move(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    aabb: &Aabb,
    mut delta: Vec3,
    input: &MoveInput,
    on_ground: bool,
    motion: &mut Vec3,
    stuck: &mut Vec3,
) -> MoveResult {
    if input.no_physics {
        return MoveResult {
            movement: delta,
            horizontal: false,
            vertical: Some((false, false)),
        };
    }
    if length_sqr(*stuck) > 1.0e-7 {
        delta = Vec3::new(delta.x * stuck.x, delta.y * stuck.y, delta.z * stuck.z);
        *stuck = Vec3::ZERO;
        *motion = Vec3::ZERO;
    }
    let movement = collide_entity(world, aabb, delta, context, input.step_height, on_ground);
    let moved_sqr = length_sqr(movement);
    let moves = moved_sqr > 1.0e-7 || length_sqr(delta) - moved_sqr < 1.0e-7;
    let pos = bottom_centre(aabb);
    let new_pos = if moves { add(pos, movement) } else { pos };
    let new_box = if moves {
        moved(aabb, [movement.x, movement.y, movement.z])
    } else {
        *aabb
    };
    let x_collision = !mth_equal(delta.x, movement.x);
    let z_collision = !mth_equal(delta.z, movement.z);
    let horizontal = x_collision || z_collision;
    let moved_vertically = delta.y.abs() > 0.0;
    let vertical = moved_vertically.then(|| {
        let vertical = delta.y != movement.y;
        (vertical, vertical && delta.y < 0.0)
    });
    // `setOnGroundWithMovement` finds the supporting block while on the ground.
    let grounded = vertical.map_or(on_ground, |(_, below)| below);
    let supporting = grounded
        .then(|| support::supporting_block(world, &below_probe(&new_box)))
        .flatten();
    let effect_pos = support::on_pos(world, new_pos, supporting, support::LEGACY_OFFSET);
    let effect_state = world.state(effect_pos);
    let vertically_collided = vertical.is_some_and(|(v, _)| v);
    if vertically_collided || horizontal {
        *motion = restitute(
            input,
            *motion,
            movement,
            (x_collision, z_collision),
            vertical.unwrap_or((false, false)),
            effect_state,
        );
    }
    let facts = player_move_facts(input);
    let base = block_speed_factor(world, new_pos, supporting, &facts);
    let factor = lerp_f32(input.movement_efficiency, base, 1.0);
    *motion = Vec3::new(
        motion.x * f64::from(factor),
        motion.y,
        motion.z * f64::from(factor),
    );
    MoveResult {
        movement,
        horizontal,
        vertical,
    }
}

/// The thin slab under a box that finds the block it stands on.
fn below_probe(aabb: &Aabb) -> Aabb {
    [
        aabb[0],
        aabb[1] - 1.0e-6,
        aabb[2],
        aabb[3],
        aabb[1],
        aabb[5],
    ]
}

/// `Mth.lerp(float)` with a double weight cast to float.
fn lerp_f32(weight: f64, start: f32, end: f32) -> f32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let weight = weight as f32;
    start + weight * (end - start)
}

/// The class facts [`block_speed_factor`] reads for a player.
fn player_move_facts(input: &MoveInput) -> MoveFacts {
    MoveFacts {
        gravity: input.gravity,
        air_drag: 0.98,
        below_offset: support::BELOW_OFFSET,
        living: true,
        max_up_step: input.step_height,
        suppresses_bounce: input.suppresses_bounce,
        no_physics: input.no_physics,
        falling_block: false,
        bounciness: 0.0,
    }
}

/// `restituteMovementAfterCollisions` for a player (no entity bounciness): the colliding
/// lateral axes stop; landing faster than gravity on a bouncy block outside
/// `#suppresses_bounce` (and not sneaking) bounces with the block's full restitution; any other
/// vertical collision stops the Y motion.
fn restitute(
    input: &MoveInput,
    current: Vec3,
    movement: Vec3,
    (x_collision, z_collision): (bool, bool),
    (vertical, below): (bool, bool),
    effect_state: u16,
) -> Vec3 {
    let mut restitution = 0.0;
    let mut after = current;
    if x_collision {
        after.x = -current.x * restitution;
    }
    if z_collision {
        after.z = -current.z * restitution;
    }
    if vertical {
        if below {
            restitution = if !(-current.y <= input.gravity)
                && !input.suppresses_bounce
                && !in_tag(effect_state, "minecraft:suppresses_bounce")
            {
                f64::from(support::bounce_restitution(effect_state))
            } else {
                0.0
            };
        }
        let (compensation, drag) = if restitution > 0.0 {
            let portion = movement.y / current.y;
            (
                portion * input.gravity,
                1.0 + portion * (f64::from(0.98_f32) - 1.0),
            )
        } else {
            (0.0, 1.0)
        };
        after.y = (compensation - current.y) * drag * restitution;
    }
    after
}

/// `onClimbable` of a player that is neither a spectator nor flying: the block at its feet is
/// `#climbable`, or an open trapdoor above a ladder facing the same way.
pub(super) fn on_climbable(world: &dyn BlockWorld, pos: Vec3) -> bool {
    let feet = block_containing(pos);
    let state = world.state(feet);
    if in_tag(state, "minecraft:climbable") {
        return true;
    }
    if !name(state).ends_with("_trapdoor") || !get_bool(state, "open") {
        return false;
    }
    let below = world.state(BlockPos::new(feet.x, feet.y - 1, feet.z));
    name(below) == "minecraft:ladder" && get(below, "facing") == get(state, "facing")
}

/// `getBlockJumpFactor` of a player at `pos` with box `aabb`: the block at the feet, else
/// (when that one is neutral) the block below that affects the movement.
pub(super) fn block_jump_factor(world: &dyn BlockWorld, pos: Vec3, aabb: &Aabb) -> f32 {
    let here = support::jump_factor(world.state(block_containing(pos)));
    if here != 1.0 {
        return here;
    }
    let supporting = support::supporting_block(world, &below_probe(aabb));
    let below = support::on_pos(world, pos, supporting, support::BELOW_OFFSET);
    support::jump_factor(world.state(below))
}

/// `BlockPos.containing`.
fn block_containing(pos: Vec3) -> BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "clamped coordinates")]
    let floor = |v: f64| v.floor() as i32;
    BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z))
}

/// What the server-side travel reads about the player for one tick.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the player"
)]
pub(super) struct TravelInput {
    /// The player's position (feet).
    pub pos: Vec3,
    /// The player's box in its pose.
    pub aabb: Aabb,
    /// The collision context.
    pub context: CollisionContext,
    /// The move facts.
    pub move_input: MoveInput,
    /// `getGravity` (the `minecraft:gravity` attribute).
    pub gravity: f64,
    /// Slow falling is active.
    pub slow_falling: bool,
    /// The levitation amplifier, if active.
    pub levitation: Option<i32>,
    /// Dolphin's grace is active.
    pub dolphins_grace: bool,
    /// `abilities.flying`.
    pub flying: bool,
    /// Sprinting.
    pub sprinting: bool,
    /// The shift key is down (`isSuppressingSlidingDownLadder`).
    pub shift_key_down: bool,
    /// The player walks on powder snow (leather boots).
    pub walks_on_powder_snow: bool,
    /// `wasInPowderSnow`.
    pub was_in_powder_snow: bool,
    /// `minecraft:friction_modifier`.
    pub friction_modifier: f64,
    /// `minecraft:air_drag_modifier`.
    pub air_drag_modifier: f64,
    /// `minecraft:water_movement_efficiency`.
    pub water_movement_efficiency: f64,
    /// The fluids the player is in.
    pub fluids: FluidHeights,
    /// Gliding (`isFallFlying`, M10b B31).
    pub fall_flying: bool,
    /// Yaw (the glide's look).
    pub yaw: f32,
    /// Pitch (the glide's look and lean).
    pub pitch: f32,
}

/// What the travel changes and remembers between ticks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TravelState {
    /// `deltaMovement`.
    pub motion: Vec3,
    /// `stuckSpeedMultiplier`.
    pub stuck: Vec3,
    /// `onGround` as the travel's own moves leave it.
    pub on_ground: bool,
    /// `verticalCollisionBelow`.
    pub below: bool,
    /// The `fly_into_wall` damage this travel dealt (`handleFallFlyingCollisions`, M10b B31).
    pub wall_damage: Option<f32>,
    /// The glide stopped on a climbable block (`stopFallFlying`, M10b B31).
    pub stop_fall_flying: bool,
    /// What the travel's moves actually moved (the clipped movements added up, M10b FX2).
    pub moved: Vec3,
    /// `deltaMovement` right after the last move (collisions applied, before the travel's
    /// drag): what a swim sound's volume reads (M10b FX4).
    pub emission_motion: Vec3,
}

impl TravelInput {
    /// `getEffectiveGravity` with the current motion: slow falling caps a fall at 0.01.
    fn effective_gravity(&self, motion: Vec3) -> f64 {
        if motion.y <= 0.0 && self.slow_falling {
            self.gravity.min(0.01)
        } else {
            self.gravity
        }
    }

    fn move_input(&self, motion: Vec3) -> MoveInput {
        MoveInput {
            gravity: self.effective_gravity(motion),
            ..self.move_input
        }
    }
}

/// One tick of `Player.travel` with no input on the server: `travelInFluid` in water or lava
/// (not while flying), else `travelFallFlying` while gliding (M10b), else `travelInAir`;
/// flying keeps 60 % of the vertical motion.
pub(super) fn travel(world: &dyn BlockWorld, input: &TravelInput, state: &mut TravelState) {
    let original_y = state.motion.y;
    let in_liquid = input.fluids.in_water || input.fluids.in_lava;
    if in_liquid && !input.flying {
        travel_in_fluid(world, input, state);
    } else if input.fall_flying {
        travel_fall_flying(world, input, state);
    } else {
        travel_in_air(world, input, state);
    }
    if input.flying {
        state.motion.y = original_y * f64::from(0.6_f32);
    }
}

/// The travel's own `move(SELF, motion)`: the collision flags and the ground state follow.
fn travel_move(world: &dyn BlockWorld, input: &TravelInput, state: &mut TravelState) -> MoveResult {
    let move_input = input.move_input(state.motion);
    let delta = state.motion;
    let result = entity_move(
        world,
        &input.context,
        &input.aabb,
        delta,
        &move_input,
        state.on_ground,
        &mut state.motion,
        &mut state.stuck,
    );
    if !move_input.no_physics
        && let Some((_, below)) = result.vertical
    {
        state.on_ground = below;
    }
    state.below = result.below(state.below);
    state.emission_motion = state.motion;
    state.moved = Vec3::new(
        state.moved.x + result.movement.x,
        state.moved.y + result.movement.y,
        state.moved.z + result.movement.z,
    );
    result
}

/// `travelInAir` (with `handleRelativeFrictionAndCalculateMovement` and `handleOnClimbable`).
fn travel_in_air(world: &dyn BlockWorld, input: &TravelInput, state: &mut TravelState) {
    let climbing = !input.move_input.no_physics && !input.flying && on_climbable(world, input.pos);
    let block_friction = if state.on_ground {
        let supporting = support::supporting_block(world, &below_probe(&input.aabb));
        let below = support::on_pos(world, input.pos, supporting, support::BELOW_OFFSET);
        modified_friction(
            support::friction(world.state(below)),
            input.friction_modifier,
        )
    } else {
        1.0
    };
    if climbing {
        state.motion = on_climbable_motion(world, input, state.motion);
    }
    let result = travel_move(world, input, state);
    let mut movement = state.motion;
    if result.horizontal && (climbing || (input.was_in_powder_snow && input.walks_on_powder_snow)) {
        movement.y = 0.2;
    }
    let mut y = movement.y;
    if let Some(amplifier) = input.levitation {
        y += (0.05 * f64::from(amplifier + 1) - movement.y) * 0.2;
    } else {
        y -= input.effective_gravity(movement);
    }
    let air_drag = modified_friction(0.91, input.air_drag_modifier);
    let friction = f64::from(block_friction * air_drag);
    let vertical = f64::from(modified_friction(0.98, input.air_drag_modifier));
    state.motion = Vec3::new(movement.x * friction, y * vertical, movement.z * friction);
}

/// `travelFallFlying` (M10b B31): on a climbable block, `travelInAir` and the glide stops;
/// otherwise the glide's motion ([`fall_flying_motion`]), the move, and the `fly_into_wall`
/// damage `(old lateral speed − new lateral speed) × 10 − 3` when the move collided sideways
/// and that is positive (`handleFallFlyingCollisions`, server side).
fn travel_fall_flying(world: &dyn BlockWorld, input: &TravelInput, state: &mut TravelState) {
    if !input.move_input.no_physics && on_climbable(world, input.pos) {
        travel_in_air(world, input, state);
        state.stop_fall_flying = true;
        return;
    }
    let last_speed = lateral_length(state.motion);
    let gravity = input.effective_gravity(state.motion);
    state.motion = fall_flying_motion(state.motion, input.pitch, input.yaw, gravity);
    let result = travel_move(world, input, state);
    if result.horizontal {
        let new_speed = lateral_length(state.motion);
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let damage = ((last_speed - new_speed) * 10.0 - 3.0) as f32;
        if damage > 0.0 {
            state.wall_damage = Some(damage);
        }
    }
}

/// The lateral length of `v` (`Vec3`'s distance in x and z).
fn lateral_length(v: Vec3) -> f64 {
    (v.x * v.x + v.z * v.z).sqrt()
}

/// `LivingEntity.updateFallFlyingMovement`: gravity eased by the lift `cos²(pitch)`, the
/// fall turned into forward speed, a climb paid with speed when looking up, the lateral
/// motion steered 10 % towards the look, then the drag `(0.99f, 0.98f, 0.99f)`.
pub(super) fn fall_flying_motion(movement: Vec3, pitch: f32, yaw: f32, gravity: f64) -> Vec3 {
    let look = plank_game::interaction::clip::view_vector(pitch, yaw);
    let lean = pitch * (std::f32::consts::PI / 180.0);
    let look_lateral = (look.x * look.x + look.z * look.z).sqrt();
    let move_lateral = lateral_length(movement);
    let lift = f64::from(lean).cos().powi(2);
    let mut m = Vec3::new(
        movement.x,
        movement.y + gravity * (-1.0 + lift * 0.75),
        movement.z,
    );
    if m.y < 0.0 && look_lateral > 0.0 {
        let convert = m.y * -0.1 * lift;
        m = Vec3::new(
            m.x + look.x * convert / look_lateral,
            m.y + convert,
            m.z + look.z * convert / look_lateral,
        );
    }
    if lean < 0.0 && look_lateral > 0.0 {
        let sin = -plank_game::interaction::place_context::mth_sin(f64::from(lean));
        let convert = move_lateral * f64::from(sin) * 0.04;
        m = Vec3::new(
            m.x - look.x * convert / look_lateral,
            m.y + convert * 3.2,
            m.z - look.z * convert / look_lateral,
        );
    }
    if look_lateral > 0.0 {
        m = Vec3::new(
            m.x + (look.x / look_lateral * move_lateral - m.x) * 0.1,
            m.y,
            m.z + (look.z / look_lateral * move_lateral - m.z) * 0.1,
        );
    }
    Vec3::new(
        m.x * f64::from(0.99_f32),
        m.y * f64::from(0.98_f32),
        m.z * f64::from(0.99_f32),
    )
}

/// `handleOnClimbable`: lateral motion within ±0.15, falling at most 0.15, and none at all
/// while sneaking (except in scaffolding).
fn on_climbable_motion(world: &dyn BlockWorld, input: &TravelInput, motion: Vec3) -> Vec3 {
    let limit = f64::from(0.15_f32);
    let mut y = motion.y.max(-limit);
    let in_scaffolding = name(world.state(block_containing(input.pos))) == "minecraft:scaffolding";
    if y < 0.0 && !in_scaffolding && input.shift_key_down {
        y = 0.0;
    }
    Vec3::new(
        motion.x.clamp(-limit, limit),
        y,
        motion.z.clamp(-limit, limit),
    )
}

/// `travelInFluid`: water (`travelInWater`) or lava (`travelInLava`), then `jumpOutOfFluid`.
fn travel_in_fluid(world: &dyn BlockWorld, input: &TravelInput, state: &mut TravelState) {
    let falling = state.motion.y <= 0.0;
    let gravity = input.effective_gravity(state.motion);
    let result = if input.fluids.in_water {
        let mut slow_down = if input.sprinting { 0.9_f32 } else { 0.8 };
        #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
        let mut efficiency = input.water_movement_efficiency as f32;
        if !state.on_ground {
            efficiency *= 0.5;
        }
        if efficiency > 0.0 {
            slow_down += (0.546_000_06 - slow_down) * efficiency;
        }
        if input.dolphins_grace {
            slow_down = 0.96;
        }
        let result = travel_move(world, input, state);
        let mut movement = state.motion;
        if result.horizontal && !input.flying && on_climbable(world, input.pos) {
            movement.y = 0.2;
        }
        let slow_down = f64::from(slow_down);
        movement = Vec3::new(
            movement.x * slow_down,
            movement.y * f64::from(0.8_f32),
            movement.z * slow_down,
        );
        state.motion = fluid_falling(input, gravity, falling, movement);
        result
    } else {
        let result = travel_move(world, input, state);
        if input.fluids.lava <= FLUID_JUMP_THRESHOLD {
            let m = state.motion;
            let slowed = Vec3::new(m.x * 0.5, m.y * f64::from(0.8_f32), m.z * 0.5);
            state.motion = fluid_falling(input, gravity, falling, slowed);
        } else {
            let m = state.motion;
            state.motion = Vec3::new(m.x * 0.5, m.y * 0.5, m.z * 0.5);
        }
        if gravity != 0.0 {
            state.motion.y += -gravity / 4.0;
        }
        result
    };
    // `jumpOutOfFluid`: against a wall with room 0.6 higher, the motion climbs out.
    let m = state.motion;
    if result.horizontal {
        let moved_box = moved(
            &input.aabb,
            [result.movement.x, result.movement.y, result.movement.z],
        );
        let probe = moved(
            &moved_box,
            [m.x, m.y + f64::from(0.6_f32) - result.movement.y, m.z],
        );
        if no_collision(world, &probe, &input.context) && !contains_any_liquid(world, &probe) {
            state.motion.y = f64::from(0.3_f32);
        }
    }
}

/// `getFluidFallingAdjustedMovement`.
fn fluid_falling(input: &TravelInput, gravity: f64, falling: bool, movement: Vec3) -> Vec3 {
    if gravity == 0.0 || input.sprinting {
        return movement;
    }
    let y = if falling
        && (movement.y - 0.005).abs() >= 0.003
        && (movement.y - gravity / 16.0).abs() < 0.003
    {
        -0.003
    } else {
        movement.y - gravity / 16.0
    };
    Vec3::new(movement.x, y, movement.z)
}

/// `Level.containsAnyLiquid(box)`.
fn contains_any_liquid(world: &dyn BlockWorld, aabb: &Aabb) -> bool {
    let floor = |v: f64| {
        #[allow(clippy::cast_possible_truncation, reason = "clamped coordinates")]
        let f = v.floor() as i32;
        f
    };
    let ceil = |v: f64| {
        #[allow(clippy::cast_possible_truncation, reason = "clamped coordinates")]
        let c = v.ceil() as i32;
        c
    };
    for x in floor(aabb[0])..ceil(aabb[3]) {
        for y in floor(aabb[1])..ceil(aabb[4]) {
            for z in floor(aabb[2])..ceil(aabb[5]) {
                if !fluid_state(world.state(BlockPos::new(x, y, z))).is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

/// The fluids the player at `facts` is in (`updateInWaterStateAndDoFluidPushing`'s heights,
/// without pushing).
pub(super) fn fluid_heights(world: &mut ChunkBlocks<'_>, entity_id: i32) -> FluidHeights {
    fluid::update_fluid_state(world, EntityRef::Player(entity_id))
}
