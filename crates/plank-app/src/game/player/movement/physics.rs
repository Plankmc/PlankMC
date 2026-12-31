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
//! of these moves, the 8-block ray's fall-distance reset, the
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
use plank_game::blocks::families::state::in_static_tag;
use plank_game::blocks::{self, BlockBehaviour};
use plank_game::entity::EntityRef;
use plank_game::entity::collider::collider_boxes;
use plank_game::entity::physics::collide::{
    collide_entity, for_each_block_shape, has_new_border_collision, moved, no_collision,
    strict_intersects, voxel_intersect,
};
use plank_game::entity::physics::fluid::{self, FluidHeights};
use plank_game::entity::physics::movement::{MoveFacts, block_speed_factor};
use plank_game::entity::physics::shapes::{CollisionContext, FULL_BLOCK};
use plank_game::entity::physics::support;
use plank_game::entity::store::EntityStore;
use plank_game::living::travel::{self, TravelBody, TravelMoveFacts, below_probe};
use plank_game::world::{BlockWorld, ContainerViewer, PlayerFacts, WorldBorder, WorldContext};
use plank_types::{BlockPos, ChunkPos, Vec3};
use plank_world::{BlockEntity, BlockWrite, Chunk, LocalPos, ScheduledTicks};

use super::super::super::chunks::ChunkManager;

// The travel's types and pieces now live in the domain (M11a TR); the move handler keeps
// reaching them here.
#[cfg(test)]
pub(super) use plank_game::living::travel::fall_flying_motion;
pub(super) use plank_game::living::travel::{MoveResult, TravelState, block_jump_factor};

/// A player's standing width and height (`Player.STANDING_DIMENSIONS`).
pub(super) const STANDING: (f32, f32) = (0.6, 1.8);
/// A crouching player's width and height (`Player.POSES`, crouching).
pub(super) const CROUCHING: (f32, f32) = (0.6, 1.5);
/// The width and height of a player swimming, crawling, gliding or spinning (`Avatar.POSES`:
/// `SWIMMING`, `FALL_FLYING`, `SPIN_ATTACK`).
const LOW: (f32, f32) = (0.6, 0.6);
/// The width and height of a sleeping player (`LivingEntity.SLEEPING_DIMENSIONS`).
const SLEEPING: (f32, f32) = (0.2, 0.2);
/// A crouching player's eye height and a standing one's.
const EYES: (f32, f32) = (1.27, 1.62);
/// The eye height of the low poses.
const LOW_EYES: f32 = 0.4;
/// The eye height of a sleeping player.
const SLEEPING_EYES: f32 = 0.2;

/// The poses of a player the server models (`Pose`). The pose decides the player's box
/// ([`Pose::size`]) and eye height ([`Pose::eye_height`]).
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
    /// `SLEEPING` (in a bed).
    Sleeping,
}

impl Pose {
    /// Width and height (`Avatar.POSES`, unscaled).
    pub(in crate::game) fn size(self) -> (f32, f32) {
        match self {
            Self::Standing => STANDING,
            Self::Crouching => CROUCHING,
            Self::Swimming | Self::FallFlying | Self::SpinAttack => LOW,
            Self::Sleeping => SLEEPING,
        }
    }

    /// The eye height, scaled by `scale` (`getDimensions(pose).eyeHeight`): the
    /// sleeping pose's dimensions are fixed, so its eye height never scales.
    pub(in crate::game) fn eye_height(self, scale: f64) -> f64 {
        if self == Self::Sleeping {
            return f64::from(SLEEPING_EYES);
        }
        #[allow(clippy::cast_possible_truncation, reason = "vanilla scales as a float")]
        let scale = scale as f32;
        let eyes = match self {
            Self::Standing => EYES.1,
            Self::Crouching => EYES.0,
            Self::Swimming | Self::FallFlying | Self::SpinAttack => LOW_EYES,
            Self::Sleeping => SLEEPING_EYES,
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
            Self::Sleeping => pose::SLEEPING,
        }
    }
}
/// Moonrise's collision epsilon.
const EPSILON: f64 = 1.0e-7;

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
    /// The level's entities, for a move that collides with the solid ones.
    entities: Option<&'a EntityStore>,
    scratch: OnceCell<Box<WorldContext>>,
}

impl<'a> ChunkBlocks<'a> {
    /// A view over `chunks` with `player` as the level's only player.
    #[allow(
        clippy::large_types_passed_by_value,
        reason = "the facts move into the view"
    )]
    pub(in crate::game) fn new(chunks: &'a ChunkManager, player: Option<PlayerFacts>) -> Self {
        Self {
            chunks,
            players: player.into_iter().collect(),
            entities: None,
            scratch: OnceCell::new(),
        }
    }

    /// The view with `entities` to collide with.
    pub(super) fn with_entities(mut self, entities: &'a EntityStore) -> Self {
        self.entities = Some(entities);
        self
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

    fn collider_entities(&self) -> &EntityStore {
        self.entities.unwrap_or(&self.context_ref().entities)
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

    /// One chunk lookup where the default asks `is_loaded` and then `state`.
    fn state_if_loaded(&self, pos: BlockPos) -> Option<u16> {
        // `& 15` keeps 0..=15.
        #[allow(clippy::cast_sign_loss, reason = "masked to 0..=15")]
        let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
        self.chunk(pos).map(|chunk| chunk.block(x, pos.y, z))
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

    /// The level's real world border: the replay and the clip checks collide with it
    /// exactly like the level's own view does (vanilla's border shape in `Entity.collide`,
    /// Paper's `COLLISION_FLAG_CHECK_BORDER`).
    fn world_border(&self) -> WorldBorder {
        self.chunks.world_border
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

    fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
        self.chunks.poi.manager().find_meeting_point(center, radius)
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
/// by 1e-7, meets no block collision shape (`Level.noCollision`; this fit does not look at
/// solid entities).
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
/// `isEntityCollidingWithAnythingNew`): whether a block collision shape or a solid
/// entity touching `new_box` (by more than 1e-7; a full block strictly) does not touch
/// `old_box`. A chunk that is not
/// loaded collides like a solid box over the part of the searched range inside it
/// (Moonrise's `COLLIDE_WITH_UNLOADED_CHUNKS`), and the world border counts when the new
/// box crosses it and the old one did not (`COLLISION_FLAG_CHECK_BORDER`).
pub(super) fn has_new_collision(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    old_box: &Aabb,
    new_box: &Aabb,
) -> bool {
    if has_new_border_collision(world, old_box, new_box) {
        return true;
    }
    if unloaded_collision(world, old_box, new_box) {
        return true;
    }
    let new_entity = collider_boxes(world, new_box, context.entity)
        .iter()
        .any(|b| voxel_intersect(new_box, b) && !voxel_intersect(old_box, b));
    if new_entity {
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
            bounced: false,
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
    let mut bounced = false;
    if vertically_collided || horizontal {
        let (after, did_bounce) = restitute(
            input,
            *motion,
            movement,
            (x_collision, z_collision),
            vertical.unwrap_or((false, false)),
            effect_state,
        );
        *motion = after;
        bounced = did_bounce;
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
        bounced,
    }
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
        emission: plank_game::entity::physics::movement::MovementEmissionFacts::NONE,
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
) -> (Vec3, bool) {
    let mut restitution = 0.0;
    let mut after = current;
    if x_collision {
        after.x = -current.x * restitution;
    }
    if z_collision {
        after.z = -current.z * restitution;
    }
    let mut bounced = restitution > 0.0 && (x_collision || z_collision);
    if vertical {
        if below {
            restitution = if !(-current.y <= input.gravity)
                && !input.suppresses_bounce
                && !in_static_tag(effect_state, "minecraft:suppresses_bounce")
            {
                f64::from(support::bounce_restitution(effect_state))
            } else {
                0.0
            };
        }
        let (compensation, drag) = if restitution > 0.0 {
            let portion = movement.y / current.y;
            bounced = true;
            (
                portion * input.gravity,
                1.0 + portion * (f64::from(0.98_f32) - 1.0),
            )
        } else {
            (0.0, 1.0)
        };
        after.y = (compensation - current.y) * drag * restitution;
    }
    (after, bounced)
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

/// The player as the domain travel's body (M11a TR): the position and the box stay where the
/// tick started (vanilla moves the player and puts it back), and the move is the player's
/// [`entity_move`] (no fall distance, no block reactions).
struct PlayerBody<'a> {
    world: &'a dyn BlockWorld,
    pos: Vec3,
    aabb: Aabb,
    context: CollisionContext,
    move_input: MoveInput,
    /// `handleOnClimbable` reset the fall distance during the travel.
    fall_reset: bool,
}

impl TravelBody for PlayerBody<'_> {
    fn world(&self) -> &dyn BlockWorld {
        self.world
    }

    fn pos(&self) -> Vec3 {
        self.pos
    }

    fn aabb(&self) -> Aabb {
        self.aabb
    }

    fn context(&self) -> CollisionContext {
        self.context
    }

    fn move_self(
        &mut self,
        delta: Vec3,
        facts: &TravelMoveFacts,
        state: &mut TravelState,
    ) -> MoveResult {
        let move_input = MoveInput {
            gravity: facts.gravity,
            ..self.move_input
        };
        entity_move(
            self.world,
            &self.context,
            &self.aabb,
            delta,
            &move_input,
            state.on_ground,
            &mut state.motion,
            &mut state.stuck,
        )
    }

    fn reset_fall_distance(&mut self) {
        self.fall_reset = true;
    }

    /// The fixed box moved by the clipped movement, then by the motion and 0.6 up less the
    /// movement's height.
    fn out_of_fluid_probe(
        &self,
        _start_pos: Vec3,
        start_box: &Aabb,
        result: &MoveResult,
        motion: Vec3,
    ) -> Aabb {
        let moved_box = moved(
            start_box,
            [result.movement.x, result.movement.y, result.movement.z],
        );
        moved(
            &moved_box,
            [
                motion.x,
                motion.y + f64::from(0.6_f32) - result.movement.y,
                motion.z,
            ],
        )
    }
}

/// One tick of `Player.travel` with no input on the server: the domain's
/// [`travel::travel`] with the player's fixed body and no drive.
///
/// Returns whether the travel reset the fall distance (`handleOnClimbable`, on a climbable
/// block).
pub(super) fn travel(world: &dyn BlockWorld, input: &TravelInput, state: &mut TravelState) -> bool {
    let mut body = PlayerBody {
        world,
        pos: input.pos,
        aabb: input.aabb,
        context: input.context,
        move_input: input.move_input,
        fall_reset: false,
    };
    let domain = travel::TravelInput {
        gravity: input.gravity,
        no_physics: input.move_input.no_physics,
        slow_falling: input.slow_falling,
        levitation: input.levitation,
        dolphins_grace: input.dolphins_grace,
        flying: input.flying,
        sprinting: input.sprinting,
        shift_key_down: input.shift_key_down,
        walks_on_powder_snow: input.walks_on_powder_snow,
        was_in_powder_snow: input.was_in_powder_snow,
        friction_modifier: input.friction_modifier,
        air_drag_modifier: input.air_drag_modifier,
        water_movement_efficiency: input.water_movement_efficiency,
        water_slow_down: 0.0,
        fluids: input.fluids,
        fluid_jump_threshold: travel::FLUID_JUMP_THRESHOLD,
        // A player's type is never in `can_float_while_ridden`.
        float_while_ridden: false,
        fall_flying: input.fall_flying,
        // Players never set discard-friction (only the breeze's long jump does).
        discard_friction: false,
        yaw: input.yaw,
        pitch: input.pitch,
        drive: None,
        climbable: None,
        fish_swim: None,
        guardian_swim: None,
        turtle_swim: None,
        omnidirectional_air_mover: false,
        frog_swim: false,
        nautilus_swim: false,
        dolphin_swim: None,
    };
    travel::travel(&mut body, &domain, state);
    body.fall_reset
}

/// The fluids the player at `facts` is in (`updateInWaterStateAndDoFluidPushing`'s heights,
/// without pushing).
pub(super) fn fluid_heights(world: &mut ChunkBlocks<'_>, entity_id: i32) -> FluidHeights {
    fluid::update_fluid_state(world, EntityRef::Player(entity_id))
}
