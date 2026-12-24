//! `Entity.move` (M10 design D10, EN §1.4) for the stored entities, in vanilla's order:
//!
//! 1. a `noPhysics` entity (an item stuck in a block this tick) translates freely and clears
//!    its collision flags;
//! 2. a piston move is clamped to ±0.51 per axis per game tick (only its first non-zero axis
//!    counts; a result of at most 1e-5 is no move);
//! 3. a pending stuck-speed multiplier (cobweb, powder snow, sweet berry bush; longer than
//!    √1e-7) scales the movement (not a piston's) and zeroes the motion;
//! 4. [`collide_entity`] clips the movement;
//! 5. the position changes when the clipped movement is longer than √1e-7 or almost all of the
//!    movement was kept (so a box 1e-7 short of a wall stays put, S7); before that, an entity
//!    that is falling and moves at least one block resets its fall distance when an 8-block ray
//!    along the movement meets a `#fall_damage_resetting` block or water; the movement is
//!    recorded for the block contact pass;
//! 6. the flags: a sideways collision when X or Z was clipped by more than 1e-5, a vertical
//!    collision when Y was clipped at all, on ground when that was downwards, then the
//!    supporting block ([`super::support`]);
//! 7. [`fall_step`] (`checkFallDamage`): out of water a fall adds to the fall distance (as a
//!    float in 26.3, a double with the fluid multiplier in 26.4); landing with a fall runs the
//!    block's `fall_on` (at the legacy on-position, 0.2 below) and the distance resets. 26.3
//!    calls it here, at the end of the move; 26.4 leaves the fall distance alone and runs it
//!    from the block effects pass ([`super::inside::apply_effects_to_body`]) after the block
//!    effects;
//! 8. the bounce (`restituteMovementAfterCollisions`): a sideways collision reverses the
//!    clipped axis by the entity's restitution (0 for every M10 kind); a vertical collision
//!    from above faster than gravity on a block outside `#suppresses_bounce` takes the block's
//!    restitution (× 0.8 for a non-living entity: slime 0.8, beds 0.6), and the new Y motion is
//!    `(gravity × kept − old Y) × lerp(kept, 1, air drag) × restitution` where `kept` is the
//!    share of the Y movement made; any other vertical collision stops the Y motion; a bounce
//!    asks the tracker for a position sync;
//! 9. the block speed factor (soul sand and honey 0.4) scales the lateral motion: the block at
//!    the position (water and bubble columns count as themselves), else the block below.
//!
//! Movement sounds and `step` game events are `NONE` for every M10 kind. Gravity and drag per
//! kind come from [`gravity_and_drag`]; ground friction from [`ground_friction`].
//!
//! The per-entity memory `Entity.move` needs between calls (the stuck multiplier, the
//! supporting block, the piston deltas, the movements of the tick, "in water") is a
//! [`MoveState`]; until the entity record carries one, a kind's tick holds it and calls
//! [`move_with`] (see [`move_entity`]).

#![allow(
    clippy::float_cmp,
    clippy::neg_cmp_op_on_partial_ord,
    reason = "vanilla's and Moonrise's exact comparisons (NaN included)"
)]

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::collide::collide_entity;
use super::shapes::CollisionContext;
use super::support::{self, Support};
use crate::blocks::families::state::{in_tag, name};
use crate::entity::mob::step_sounds;
use crate::entity::{Entity, EntityBase, EntityKind, EntityRef};
use crate::fluids::state::fluid_state;
use crate::world::BlockWorld;

/// `MoverType`: who moves the entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoverType {
    /// The entity's own tick.
    SelfMove,
    /// A player's move packet.
    Player,
    /// A piston (the ±0.51 clamp per tick).
    Piston,
    /// A shulker box lid.
    ShulkerBox,
    /// A shulker.
    Shulker,
}

/// How an entity's `isFlapping` is decided (the movement emission's `processFlappingMovement`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FlapRule {
    /// Never flaps (`Entity.isFlapping`).
    #[default]
    Never,
    /// Flaps whenever it is not on the ground (the allay; a bat while not resting).
    Airborne,
    /// Flaps every `period` ticks, offset by `offset` (the phantom, the vex).
    Every {
        /// Ticks between flaps.
        period: i32,
        /// The phase offset (a phantom's entity id times 3).
        offset: i32,
    },
    /// Flaps every `period` ticks while airborne (the bee).
    AirborneEvery {
        /// Ticks between flaps.
        period: i32,
        /// The phase offset.
        offset: i32,
    },
    /// Flaps once the distance flown passes `next_flap`, which a flap moves on by half the
    /// flap speed (the chicken and the parrot).
    ByDistance,
}

/// What the movement emission (`Entity.applyMovementEmissionAndPlaySound`) reads of an
/// entity: whether it emits game events at all, and the class facts the step, swim and flap
/// rules test.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the entity class"
)]
pub struct MovementEmissionFacts {
    /// `getMovementEmission().emitsEvents()`.
    pub events: bool,
    /// `getMovementEmission().emitsSounds()`: step and swim sounds.
    pub sounds: bool,
    /// The type's own distance to the next step (`None`: the next whole block).
    pub stride: Option<f32>,
    /// `isSwimming()`: a swimming entity makes no step.
    pub is_swimming: bool,
    /// `isCrouching()` (a crouching still entity steps).
    pub is_crouching: bool,
    /// `isOnRails()`.
    pub is_on_rails: bool,
    /// `isPassenger()`: a passenger emits nothing.
    pub is_passenger: bool,
    /// The flap rule.
    pub flap: FlapRule,
    /// `flapSpeed` of a [`FlapRule::ByDistance`] entity.
    pub flap_speed: f32,
    /// `getTickCount()` (the tick-based flap rules).
    pub tick_count: i32,
    /// `onGround()` after the move (the airborne flap rule).
    pub on_ground: bool,
    /// A spectator: no vibration is heard from it.
    pub spectator: bool,
    /// `isSteppingCarefully()` (sneaking).
    pub stepping_carefully: bool,
    /// The `onFlap` sound of a flapping entity (the parrot's `entity.parrot.fly`, played at
    /// 0.15 volume and pitch 1); a chicken's flap plays none.
    pub flap_sound: Option<u32>,
}

impl MovementEmissionFacts {
    /// The default facts, as a constant for the const constructors.
    pub const NONE: Self = Self {
        events: false,
        sounds: false,
        stride: None,
        is_swimming: false,
        is_crouching: false,
        is_on_rails: false,
        is_passenger: false,
        flap: FlapRule::Never,
        flap_speed: 0.0,
        tick_count: 0,
        on_ground: false,
        spectator: false,
        stepping_carefully: false,
        flap_sound: None,
    };

    /// The facts of a living entity: `MovementEmission.ALL` unless a species overrides it
    /// (the bat, the squid, the endermite, the guardian, the silverfish and the breeze emit
    /// events only, the shulker none).
    fn for_living(entity: &Entity) -> Self {
        let EntityKind::Mob(mob) = &entity.kind else {
            return Self::default();
        };
        let type_name = crate::entity::types::type_name(entity.base.type_id);
        let events = !matches!(type_name, Some("minecraft:shulker"));
        Self {
            events,
            sounds: events && step_sounds::emits_sounds(entity.base.type_id),
            stride: step_sounds::stride(entity.base.type_id),
            // `Drowned.updateSwimming`: the only mob that sets its swimming flag.
            is_swimming: matches!(
                mob.species,
                crate::entity::mob::species::Species::Drowned(_)
            ) && swimming_flag(entity),
            is_passenger: entity.base.vehicle.is_some(),
            is_crouching: matches!(&mob.species, crate::entity::mob::species::Species::Fox(data) if data.crouching()),
            flap: flap_rule(mob, type_name, entity.base.id),
            flap_speed: flap_speed(&mob.species),
            tick_count: entity.base.tick_count,
            on_ground: entity.base.on_ground,
            // `Parrot.onFlap`: the fly sound (a chicken's flap is silent).
            flap_sound: matches!(type_name, Some("minecraft:parrot"))
                .then(|| crate::entity::mob::sounds::sound_id("minecraft:entity.parrot.fly"))
                .flatten(),
            ..Self::default()
        }
    }

    /// The context's source facts: spectator and sneaking (the post adds the dampening).
    pub fn source_flags(self) -> crate::world::game_event::SourceFlags {
        crate::world::game_event::SourceFlags {
            spectator: self.spectator,
            stepping_carefully: self.stepping_carefully,
            dampens_vibrations: false,
        }
    }
}

/// The shared swimming flag (bit 4) of the entity's synched data.
fn swimming_flag(entity: &Entity) -> bool {
    crate::entity::data::index(entity.base.type_id, "DATA_SHARED_FLAGS_ID").is_some_and(|slot| {
        matches!(
            entity.base.data.get(slot),
            Some(crate::entity::data::DataValue::Byte(flags)) if flags & 0x10 != 0
        )
    })
}

/// The flap rule of an entity type (see [`FlapRule`]).
fn flap_rule(mob: &crate::entity::mob::Mob, type_name: Option<&str>, id: i32) -> FlapRule {
    match type_name {
        Some("minecraft:allay") => FlapRule::Airborne,
        Some("minecraft:bat") => {
            if crate::entity::mob::kinds::bat::mob_resting(mob) {
                FlapRule::Never
            } else {
                // `tickCount % 10 == 0`.
                FlapRule::Every {
                    period: 10,
                    offset: 0,
                }
            }
        }
        // `Mth.ceil(1.4959966F)`, `Mth.ceil(24.166098F)`, `Mth.ceil(π × 5 / 4)`.
        Some("minecraft:bee") => FlapRule::AirborneEvery {
            period: 2,
            offset: 0,
        },
        Some("minecraft:phantom") => FlapRule::Every {
            period: 25,
            // `getUniqueFlapTickOffset`: the entity id times 3.
            offset: id.wrapping_mul(3),
        },
        Some("minecraft:vex") => FlapRule::Every {
            period: 4,
            offset: 0,
        },
        Some("minecraft:chicken" | "minecraft:parrot") => FlapRule::ByDistance,
        _ => FlapRule::Never,
    }
}

/// The flap speed of a species that flaps by distance (the chicken and the parrot keep it in
/// their record).
fn flap_speed(species: &crate::entity::mob::species::Species) -> f32 {
    use crate::entity::mob::species::Species;
    match species {
        Species::Chicken(data) => data.flap_speed,
        Species::Parrot(data) => data.flap_speed,
        _ => 0.0,
    }
}

/// Which family of gravity and drag constants an entity uses (cited to the classes, D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionKind {
    /// `ItemEntity`: gravity 0.04, drag 0.98.
    Item,
    /// `ExperienceOrb`: gravity 0.03, drag 0.98.
    ExperienceOrb,
    /// `FallingBlockEntity`: gravity 0.04, drag 0.98.
    FallingBlock,
    /// `PrimedTnt`: gravity 0.04, drag 0.98.
    PrimedTnt,
}

/// `(getDefaultGravity, getAirDrag)` of a motion kind.
pub const fn gravity_and_drag(kind: MotionKind) -> (f64, f32) {
    match kind {
        MotionKind::ExperienceOrb => (0.03, 0.98),
        MotionKind::Item | MotionKind::FallingBlock | MotionKind::PrimedTnt => (0.04, 0.98),
    }
}

/// The `causeFallDamage(distance, multiplier, source)` a block's `fall_on` asks for (D10,
/// D25): hay 0.2, slime 0 unless sneaking, beds and shelf mushrooms half the distance,
/// pointed dripstone +2.5 and twice with `stalagmite`. A `fall_on` that calls nothing
/// (slime while sneaking, powder snow) is [`FallDamage::not_called`]: no statistic, no
/// impulse cap and no passenger propagation, exactly as if `causeFallDamage` never ran.
#[derive(Debug, Clone, PartialEq)]
pub struct FallDamage {
    /// The fall distance counted.
    pub distance: f64,
    /// The damage multiplier.
    pub multiplier: f32,
    /// The `minecraft:damage_type` key.
    pub kind: &'static str,
    /// Whether the block's `fallOn` called `causeFallDamage` at all.
    pub called: bool,
}

impl FallDamage {
    /// Vanilla's base `fallOn`: the whole fall, multiplier 1, `minecraft:fall`.
    pub const fn plain(distance: f64) -> Self {
        Self {
            distance,
            multiplier: 1.0,
            kind: "minecraft:fall",
            called: true,
        }
    }

    /// A `fallOn` that asks for no `causeFallDamage` (the distance is kept for callers
    /// that read it, the multiplier is 0).
    pub const fn not_called(distance: f64) -> Self {
        Self {
            distance,
            multiplier: 0.0,
            kind: "minecraft:fall",
            called: false,
        }
    }
}

/// `Entity.Movement`: one recorded move of the tick, for the block contact pass (D11).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Movement {
    /// Where the move started.
    pub from: Vec3,
    /// Where it ended.
    pub to: Vec3,
    /// The movement asked for (`axisDependentOriginalMovement`; `None` for merged or
    /// synthesised moves).
    pub delta: Option<Vec3>,
}

/// `movementThisTick` keeps at most this many moves (the oldest two merge).
pub const MAX_MOVEMENTS: usize = 100;

/// What `Entity.move` remembers about an entity between calls (fields of `Entity`).
#[derive(Debug, Clone, PartialEq)]
pub struct MoveState {
    /// `stuckSpeedMultiplier`, set by cobwebs, powder snow and sweet berry bushes (CF).
    pub stuck_speed_multiplier: Vec3,
    /// The supporting block memory.
    pub support: Support,
    /// `pistonDeltas` (X, Y, Z).
    pub piston_deltas: [f64; 3],
    /// `pistonDeltasGameTime`.
    pub piston_deltas_game_time: i64,
    /// `movementThisTick`.
    pub movements: Vec<Movement>,
    /// `wasTouchingWater` (set by the fluid pass, CF): a fall in water does not count.
    pub in_water: bool,
    /// 26.4 `EntityFluidInteraction`: a water fluid was touched while moving since the last
    /// fluid update, so the fall multiplier is 0. The fluid pass clears it.
    pub touched_water: bool,
    /// The heights of the last fluid update (26.4's fall multiplier reads them).
    pub fluid_heights: super::fluid::FluidHeights,
    /// `finalMovementsThisTick`: what the last [`MoveState::take_movements`] returned, for a
    /// tick without a move (`applyEffectsFromBlocksForLastMovements`, a resting item).
    pub final_movements: Vec<Movement>,
    /// `moveDist`: the walked distance, for the step cadence.
    pub move_dist: f32,
    /// `nextStep`: the walked distance of the next step.
    pub next_step: f32,
    /// The amethyst chime's memory.
    pub chime: step_sounds::Chime,
    /// `flyDist`: the flown distance, for the flap rules.
    pub fly_dist: f32,
    /// `nextFlap` of a [`FlapRule::ByDistance`] entity (`None` until the first flap: 1.0).
    pub next_flap: Option<f32>,
}

impl Default for MoveState {
    fn default() -> Self {
        Self {
            stuck_speed_multiplier: Vec3::ZERO,
            support: Support::default(),
            piston_deltas: [0.0; 3],
            piston_deltas_game_time: 0,
            movements: Vec::new(),
            in_water: false,
            touched_water: false,
            fluid_heights: super::fluid::FluidHeights::default(),
            final_movements: Vec::new(),
            move_dist: 0.0,
            // `Entity.nextStep` starts at 1.
            next_step: 1.0,
            chime: step_sounds::Chime::default(),
            fly_dist: 0.0,
            next_flap: None,
        }
    }
}

impl MoveState {
    /// `addMovementThisTick`: records a move, merging the oldest two beyond
    /// [`MAX_MOVEMENTS`].
    pub fn record(&mut self, movement: Movement) {
        if self.movements.len() >= MAX_MOVEMENTS {
            let first = self.movements.remove(0);
            let second = self.movements.remove(0);
            self.movements.insert(
                0,
                Movement {
                    from: first.from,
                    to: second.to,
                    delta: None,
                },
            );
        }
        self.movements.push(movement);
    }

    /// The first half of `applyEffectsFromBlocks`: the moves of the tick (taken, the record
    /// cleared), one from `old_pos` to `pos` when there was none, and a closing one from the
    /// last recorded end to `pos` when the entity has moved on since. They are kept as
    /// [`MoveState::final_movements`].
    pub fn take_movements(&mut self, old_pos: Vec3, pos: Vec3) -> Vec<Movement> {
        let mut movements = std::mem::take(&mut self.movements);
        match movements.last() {
            None => movements.push(Movement {
                from: old_pos,
                to: pos,
                delta: None,
            }),
            Some(last) if last.to.distance_squared(pos) > f64::from(9.999_999_4e-11_f32) => {
                movements.push(Movement {
                    from: last.to,
                    to: pos,
                    delta: None,
                });
            }
            Some(_) => {}
        }
        self.final_movements.clone_from(&movements);
        movements
    }

    /// `makeStuckInBlock`: the next move is scaled by `multiplier`.
    pub fn make_stuck(&mut self, multiplier: Vec3) {
        self.stuck_speed_multiplier = multiplier;
    }
}

/// What `Entity.move` needs to know about the moving entity's class.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the entity class"
)]
pub struct MoveFacts {
    /// `getGravity` (0 with `NoGravity`); the effective gravity of the bounce.
    pub gravity: f64,
    /// `getAirDrag`.
    pub air_drag: f32,
    /// `getBlockPosBelowThatAffectsMyMovement`'s offset ([`support::BELOW_OFFSET`], or
    /// [`support::ITEM_BELOW_OFFSET`] for items and orbs).
    pub below_offset: f32,
    /// A living entity (full block restitution).
    pub living: bool,
    /// `maxUpStep` (0 for every M10 kind; players 0.6).
    pub max_up_step: f32,
    /// `isSuppressingBounce` (a sneaking player).
    pub suppresses_bounce: bool,
    /// `noPhysics` this tick.
    pub no_physics: bool,
    /// A falling block (powder snow is solid for it).
    pub falling_block: bool,
    /// `getEntityBounciness` (0 for every M10 kind).
    pub bounciness: f64,
    /// What the movement emission reads (`Entity.applyMovementEmissionAndPlaySound`).
    pub emission: MovementEmissionFacts,
}

impl MoveFacts {
    /// The facts of a non-living entity of motion kind `kind` (`no_gravity`: `NoGravity`).
    pub const fn for_kind(kind: MotionKind, no_gravity: bool) -> Self {
        let (gravity, air_drag) = gravity_and_drag(kind);
        Self {
            gravity: if no_gravity { 0.0 } else { gravity },
            air_drag,
            below_offset: match kind {
                MotionKind::Item | MotionKind::ExperienceOrb => support::ITEM_BELOW_OFFSET,
                MotionKind::FallingBlock | MotionKind::PrimedTnt => support::BELOW_OFFSET,
            },
            living: false,
            max_up_step: 0.0,
            suppresses_bounce: false,
            no_physics: false,
            falling_block: matches!(kind, MotionKind::FallingBlock),
            bounciness: 0.0,
            emission: MovementEmissionFacts::NONE,
        }
    }

    /// The facts of a stored entity (a static entity, a projectile or a cloud: no gravity, the
    /// default drag).
    pub fn of(entity: &Entity) -> Self {
        let kind = match &entity.kind {
            EntityKind::Item(_) => MotionKind::Item,
            EntityKind::ExperienceOrb(_) => MotionKind::ExperienceOrb,
            EntityKind::FallingBlock(_) => MotionKind::FallingBlock,
            EntityKind::PrimedTnt(_) => MotionKind::PrimedTnt,
            // M11a: mobs move with the living facts (TR).
            EntityKind::Mob(_) => return Self::for_living(entity),
            // A boat or a minecart emits game events from its moves (`MovementEmission.EVENTS`).
            EntityKind::Vehicle(_) => {
                return Self {
                    gravity: 0.0,
                    below_offset: support::BELOW_OFFSET,
                    falling_block: false,
                    emission: MovementEmissionFacts {
                        events: true,
                        ..MovementEmissionFacts::default()
                    },
                    ..Self::for_kind(MotionKind::PrimedTnt, true)
                };
            }
            // Projectiles move by their own rules (M10b B2); clouds do not move.
            EntityKind::Static(_)
            | EntityKind::Projectile(_)
            | EntityKind::AreaEffectCloud(_)
            | EntityKind::Lightning(_)
            | EntityKind::Fangs(_)
            | EntityKind::OminousItemSpawner(_)
            | EntityKind::Display(_)
            | EntityKind::Interaction(_)
            | EntityKind::Marker => {
                return Self {
                    gravity: 0.0,
                    below_offset: support::BELOW_OFFSET,
                    falling_block: false,
                    ..Self::for_kind(MotionKind::PrimedTnt, true)
                };
            }
        };
        Self::for_kind(kind, entity.base.no_gravity)
    }

    /// The facts of a living stored entity (M11a design §5 TR): `getGravity` (the
    /// `minecraft:gravity` attribute, 0 with `NoGravity`), `getAirDrag` (0.98 through the
    /// `minecraft:air_drag_modifier`), `maxUpStep` (the `minecraft:step_height` attribute),
    /// the full block restitution of a living entity, and no bounce suppression. An entity
    /// without a living state gets the static facts.
    pub fn for_living(entity: &Entity) -> Self {
        let EntityKind::Mob(mob) = &entity.kind else {
            return Self {
                gravity: 0.0,
                below_offset: support::BELOW_OFFSET,
                falling_block: false,
                ..Self::for_kind(MotionKind::PrimedTnt, true)
            };
        };
        let attributes = &mob.living.attributes;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's step height is a float"
        )]
        let max_up_step = if crate::entity::mob::kinds::sulfur_cube::has_body(mob) {
            // CU: `SulfurCube.maxUpStep` is 0 while it holds an item.
            0.0
        } else {
            attributes.value("minecraft:step_height") as f32
        };
        Self {
            gravity: if entity.base.no_gravity {
                0.0
            } else {
                attributes.value("minecraft:gravity")
            },
            air_drag: crate::living::travel::modified_friction(
                0.98,
                attributes.value("minecraft:air_drag_modifier"),
            ),
            below_offset: support::BELOW_OFFSET,
            living: true,
            max_up_step,
            suppresses_bounce: false,
            // M11c1 IS: a vex has no physics against blocks.
            no_physics: crate::entity::mob::kinds::vex::is_vex(&mob.species),
            falling_block: false,
            // `LivingEntity.getEntityBounciness`: the attribute (CU: sulfur cubes bounce).
            bounciness: attributes.value("minecraft:bounciness"),
            emission: MovementEmissionFacts::for_living(entity),
        }
    }
}

/// Where an entity landed with a fall (`fallOn` ran).
#[derive(Debug, Clone, PartialEq)]
pub struct Landing {
    /// The block landed on (the legacy on-position).
    pub pos: BlockPos,
    /// Its state.
    pub state: u16,
    /// What the block's `fall_on` asks for; the kind applies it (`causeFallDamage`: only the
    /// falling block hurts anything among the M10 kinds).
    pub damage: FallDamage,
}

/// What one `Entity.move` did.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent outcomes of a move"
)]
pub struct MoveOutcome {
    /// The position changed.
    pub moved: bool,
    /// The clipped movement.
    pub movement: Vec3,
    /// The entity landed with a fall.
    pub landing: Option<Landing>,
    /// The entity bounced (the tracker syncs its position).
    pub bounced: bool,
    /// The move took the flap branch (the supporting block is air); the species decides
    /// whether it flapped.
    pub flap: bool,
    /// A temporarily active entity's move that did not happen: it left the entity's
    /// collision flags as they were.
    pub cancelled: bool,
}

/// `Entity.move(mover, delta)` of the stored entity `id` with a fresh [`MoveState`]: position,
/// collision flags, fall distance and the block reactions, in vanilla's order. The state's
/// memory (supporting block, stuck multiplier, piston deltas, moves of the tick) is lost; a
/// kind's tick keeps its own [`MoveState`] and calls [`move_with`].
pub fn move_entity(
    world: &mut dyn BlockWorld,
    id: i32,
    mover: MoverType,
    delta: Vec3,
) -> MoveOutcome {
    let Some(facts) = world.context_ref().entities.get(id).map(MoveFacts::of) else {
        return MoveOutcome::default();
    };
    // The state lives in the entity (`EntityBase::physics`): take it out for the move, so the
    // world stays borrowable, and put it back afterwards.
    let mut state =
        base_mut(world, id).map_or_else(MoveState::default, |b| std::mem::take(&mut b.physics));
    let outcome = move_with(world, id, &mut state, &facts, mover, delta);
    if let Some(base) = base_mut(world, id) {
        base.physics = state;
    }
    outcome
}

/// [`ActivationState::cancels_self_move`] for the stored entity `id` about to move by
/// `delta`.
///
/// [`ActivationState::cancels_self_move`]: crate::entity::activation::ActivationState::cancels_self_move
fn cancels_self_move(world: &dyn BlockWorld, id: i32, delta: Vec3) -> bool {
    let activation = &world.context_ref().entities.activation;
    base(world, id)
        .is_some_and(|base| activation.cancels_self_move(id, base.type_id, delta == base.motion))
}

/// The stored entity's common fields.
fn base(world: &dyn BlockWorld, id: i32) -> Option<&EntityBase> {
    world.context_ref().entities.get(id).map(|e| &e.base)
}

/// The stored entity's common fields, mutable.
fn base_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut EntityBase> {
    world.context().entities.get_mut(id).map(|e| &mut e.base)
}

/// `Entity.setPos`: the position, and the index entry following it.
fn set_pos(world: &mut dyn BlockWorld, id: i32, pos: Vec3) {
    if let Some(base) = base_mut(world, id) {
        base.pos = pos;
    }
    world.context().entities.moved(id);
}

/// `Entity.move(mover, delta)` of the stored entity `id` with its [`MoveState`] and class
/// facts; see the module documentation.
#[allow(
    clippy::too_many_lines,
    reason = "vanilla's `Entity.move`, step by step"
)]
pub fn move_with(
    world: &mut dyn BlockWorld,
    id: i32,
    state: &mut MoveState,
    facts: &MoveFacts,
    mover: MoverType,
    mut delta: Vec3,
) -> MoveOutcome {
    let mut outcome = MoveOutcome::default();
    // What the move reads of the base before it (not a clone: the base holds heap data).
    let Some((start, aabb, mut context)) = base(world, id).map(|base| {
        (
            StartFacts {
                pos: base.pos,
                on_ground: base.on_ground,
                fall_distance: base.fall_distance,
                width: base.width,
                height: base.height,
            },
            base.bounding_box(),
            CollisionContext::of_entity(EntityRef::Stored(id), base, facts.falling_block),
        )
    }) else {
        return outcome;
    };
    // The fall rule of the kind (a no-op for some species, the strider's lava rule, the
    // boat's) and whether it rides something.
    let fall_kind = fall_kind_of(world.as_dyn(), id);
    let is_passenger = base(world, id).is_some_and(|b| b.vehicle.is_some());
    // M11c1 NF: the strider's `canStandOnFluid(lava)`.
    context.stands_on_lava = crate::entity::mob::kinds::strider::stands_on_lava(world, id);
    // `PowderSnowBlock.canEntityWalkOnPowderSnow`: the type tag or leather boots.
    context.walks_on_powder_snow = world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(crate::living::travel::entity_walks_on_powder_snow);
    if facts.no_physics {
        let pos = add(start.pos, delta);
        set_pos(world, id, pos);
        if let Some(base) = base_mut(world, id) {
            base.horizontal_collision = false;
            base.vertical_collision = false;
            base.vertical_collision_below = false;
            base.minor_horizontal_collision = false;
        }
        outcome.moved = true;
        outcome.movement = delta;
        return outcome;
    }
    if mover == MoverType::Piston {
        delta = limit_piston_movement(world.game_time(), state, delta);
        if delta == Vec3::ZERO {
            return outcome;
        }
    }
    let multiplier = state.stuck_speed_multiplier;
    if length_sqr(multiplier) > 1.0e-7 {
        if mover != MoverType::Piston {
            delta = Vec3::new(
                delta.x * multiplier.x,
                delta.y * multiplier.y,
                delta.z * multiplier.z,
            );
        }
        state.stuck_speed_multiplier = Vec3::ZERO;
        if let Some(base) = base_mut(world, id) {
            base.motion = Vec3::ZERO;
        }
    }

    // Paper: a temporarily active entity (not an item) that moves itself by exactly its
    // motion stands still instead. A stuck multiplier has already made it another vector.
    if mover == MoverType::SelfMove
        && length_sqr(multiplier) <= 1.0e-7
        && cancels_self_move(world.as_dyn(), id, delta)
    {
        if let Some(base) = base_mut(world, id) {
            base.motion = Vec3::ZERO;
        }
        outcome.cancelled = true;
        return outcome;
    }

    // A player-controlled entity is client-authoritative (`isLocalInstanceAuthoritative` is
    // false); a living one also steps a full block up (`LivingEntity.maxUpStep`).
    let client_authoritative =
        crate::entity::riding::controlling_player_of_level(world.as_dyn(), id).is_some();
    let max_up_step = if client_authoritative && facts.living {
        facts.max_up_step.max(1.0)
    } else {
        facts.max_up_step
    };
    let movement = collide_entity(
        world.as_dyn(),
        &aabb,
        delta,
        &context,
        max_up_step,
        start.on_ground,
    );
    outcome.movement = movement;
    let moved_sqr = length_sqr(movement);
    let mut fall_distance = start.fall_distance;
    let mut pos = start.pos;
    if moved_sqr > 1.0e-7 || length_sqr(delta) - moved_sqr < 1.0e-7 {
        // 26.4 moved this clip ray into `Entity.onInsideBlock` (the inside pass).
        if plank_data::game_data::current() != plank_data::GameVersion::V26_4
            && fall_distance != 0.0
            && moved_sqr >= 1.0
            && fall_reset_ray_hits(world.as_dyn(), pos, movement)
        {
            fall_distance = 0.0;
        }
        let new_pos = add(pos, movement);
        state.record(Movement {
            from: pos,
            to: new_pos,
            delta: Some(delta),
        });
        pos = new_pos;
        set_pos(world, id, pos);
        outcome.moved = true;
    }

    let x_collision = !mth_equal(delta.x, movement.x);
    let z_collision = !mth_equal(delta.z, movement.z);
    let horizontal = x_collision || z_collision;
    let moved_vertically = delta.y.abs() > 0.0;
    // `Entity.move`: the vertical flags, the ground flag and the supporting block of an
    // entity its player's client moves follow only a move with a vertical part.
    let follows_vertical = moved_vertically || !client_authoritative;
    #[allow(clippy::float_cmp, reason = "vanilla compares exactly")]
    let vertical = delta.y != movement.y;
    let below = vertical && delta.y < 0.0;
    let on_ground = if follows_vertical {
        below
    } else {
        start.on_ground
    };
    if follows_vertical {
        let landing_box = moved_box(start.width, start.height, pos);
        support::check_supporting_block(
            world.as_dyn(),
            &context,
            &mut state.support,
            &landing_box,
            pos,
            on_ground,
            Some(movement),
        );
    }
    if let Some(base) = base_mut(world, id) {
        base.horizontal_collision = horizontal;
        if follows_vertical {
            base.vertical_collision = vertical;
            base.vertical_collision_below = below;
        }
        base.on_ground = on_ground;
        base.minor_horizontal_collision = false;
        // 26.4 leaves the fall distance alone here: the block effects pass runs it.
        if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
            base.fall_distance = fall_distance;
        }
    }

    // `checkFallDamage` at the legacy on-position.
    let effect_pos = support::on_pos(
        world.as_dyn(),
        pos,
        state.support.block,
        support::LEGACY_OFFSET,
    );
    let effect_state = world.state(effect_pos);
    // 26.3 runs the fall step here, inside `move`; 26.4 runs it from the block effects pass
    // (`inside::apply_effects_to_body`) after the block effects, and `move` leaves the fall
    // distance alone. For a client-authoritative entity neither version runs it here: the
    // move-vehicle packet does.
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 && !client_authoritative {
        if facts.living && !state.in_water {
            // 26.3 `LivingEntity.checkFallDamage` updates the fluids first when not in
            // water (26.4 does not).
            fall_fluid_update(world, id, state);
            if let Some(base) = base(world, id) {
                fall_distance = base.fall_distance;
            }
        }
        let context = FallContext {
            pos,
            on_ground,
            effect_pos,
            effect_state,
            support: state.support.block,
            emission: facts.emission,
            kind: fall_kind,
            is_passenger,
        };
        outcome.landing = fall_step(
            world,
            EntityRef::Stored(id),
            &mut fall_distance,
            movement.y,
            &context,
            state.in_water,
            1.0,
        );
    }
    {
        let Some(base) = base_mut(world, id) else {
            return outcome;
        };
        if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
            base.fall_distance = fall_distance;
        }
        if base.removal.is_some() {
            return outcome;
        }

        // `canSimulateMovement`: the bounce of a client-moved entity is its client's.
        if !client_authoritative && ((moved_vertically && vertical) || horizontal) {
            let current = base.motion;
            let (after, bounced) = restitute(
                facts,
                current,
                movement,
                x_collision,
                z_collision,
                vertical,
                below,
                effect_state,
            );
            base.motion = after;
            if bounced {
                // `bounceOn` has no M10 implementer; game event `bounce` (M11).
                base.sync_position = true;
                outcome.bounced = true;
            }
        }
    }
    if outcome.bounced {
        let context = emission_context(facts.emission, EntityRef::Stored(id), None);
        world.post_game_event(crate::world::game_event::GameEvent::BOUNCE, pos, &context);
    }

    outcome.flap = apply_movement_emission(
        world,
        id,
        state,
        facts,
        movement,
        effect_pos,
        effect_state,
        pos,
        on_ground,
    );

    let factor = f64::from(block_speed_factor(
        world.as_dyn(),
        pos,
        state.support.block,
        facts,
    ));
    if let Some(base) = base_mut(world, id) {
        base.motion = Vec3::new(
            base.motion.x * factor,
            base.motion.y,
            base.motion.z * factor,
        );
    }
    outcome
}

/// The `checkFallDamage` variant of an entity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FallKind {
    /// `Entity.checkFallDamage` (and the living damage after it): the block's `fallOn`,
    /// the `hit_ground` game event, the reset.
    #[default]
    Entity,
    /// A no-op `checkFallDamage` (the parrot, bat, ghast, happy ghast, allay, bee, phantom):
    /// no block `fallOn`, no `hit_ground`, no reset.
    None,
    /// `Strider.checkFallDamage`: in lava only the reset; otherwise the base landing.
    Strider,
    /// `AbstractBoat.checkFallDamage`: only the last Y motion (the caller keeps it) and the
    /// reset on the ground, no block `fallOn`.
    Boat,
}

/// The fall rule of a stored entity's `checkFallDamage`.
pub fn fall_kind_of_entity(entity: &Entity) -> FallKind {
    match &entity.kind {
        EntityKind::Mob(mob) => crate::entity::mob::kinds::fall_kind_of_species(&mob.species),
        EntityKind::Vehicle(vehicle) if vehicle.boat().is_some() => FallKind::Boat,
        _ => FallKind::Entity,
    }
}

/// [`fall_kind_of_entity`] of the stored entity `id` (`Entity` for a missing record).
pub fn fall_kind_of(world: &dyn BlockWorld, id: i32) -> FallKind {
    world
        .context_ref()
        .entities
        .get(id)
        .map_or(FallKind::Entity, fall_kind_of_entity)
}

/// What the fall step reads of the landing besides the fall distance itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FallContext {
    /// The entity's position after the move (the `hit_ground` event's origin).
    pub pos: Vec3,
    /// `onGround` after the move.
    pub on_ground: bool,
    /// The legacy on-position: the block the landing runs on.
    pub effect_pos: BlockPos,
    /// Its state.
    pub effect_state: u16,
    /// The supporting block (its state is the `hit_ground` context when set).
    pub support: Option<BlockPos>,
    /// The movement emission facts (the `hit_ground` context flags).
    pub emission: MovementEmissionFacts,
    /// The `checkFallDamage` variant.
    pub kind: FallKind,
    /// `isPassenger` (the boat's rule).
    pub is_passenger: bool,
}

/// The fall step (`Entity.checkFallDamage`): the downward move subtracted from `fall`, the
/// fluid multiplier, then the landing (the block's `fall_on` with the `causeFallDamage` pass
/// to the passengers, the `hit_ground` game event, the reset). Returns the landing when the
/// entity landed with a fall; the entity's own `causeFallDamage` damage is the caller's.
///
/// 26.3 (called from [`move_with`]) subtracts the move as a float and skips it in water;
/// 26.4 (called from the block effects pass, [`super::inside`]) subtracts it as a double and
/// multiplies by `multiplier` (the last fluid update's fall multiplier). `in_water` is the
/// last fluid update's mark.
pub fn fall_step(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
    fall: &mut f64,
    delta_y: f64,
    context: &FallContext,
    in_water: bool,
    multiplier: f64,
) -> Option<Landing> {
    let before_move_fall = *fall;
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        if delta_y < 0.0 {
            *fall -= delta_y;
        }
        *fall *= multiplier;
    } else if !in_water && delta_y < 0.0 {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla subtracts the movement as a float"
        )]
        let fallen = delta_y as f32;
        *fall -= f64::from(fallen);
    }
    if context.kind == FallKind::Boat {
        // `AbstractBoat.checkFallDamage`: no block `fallOn`; the last Y motion is kept by
        // the caller and the fall resets on the ground for a boat that rides nothing.
        if !context.is_passenger && context.on_ground {
            *fall = 0.0;
        }
        return None;
    }
    let strider_in_lava = context.kind == FallKind::Strider
        && match entity {
            EntityRef::Stored(id) => {
                crate::entity::mob::kinds::strider::in_lava(world.as_dyn(), id)
            }
            EntityRef::Player(_) => false,
        };
    // `LivingEntity.checkFallDamage`'s dust, before the block's `fallOn`: 26.3 uses the
    // distance before the landing move's delta (its `checkFallDamage` ran before
    // `Entity.checkFallDamage` subtracted `ya`), 26.4 the updated distance.
    let dust_distance = if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        *fall
    } else {
        before_move_fall
    };
    // `LivingEntity.checkFallDamage`'s first step: on the ground with a fall, the
    // location-based enchantment effects rerun (`onChangedBlock`), before the dust
    // and the block's `fallOn`. A no-op `checkFallDamage` class and a strider in lava
    // (its own override) skip it.
    if context.kind != FallKind::None
        && !strider_in_lava
        && context.on_ground
        && dust_distance > 0.0
        && let EntityRef::Stored(id) = entity
    {
        crate::entity::mob::tick::location_changed_on_landing(world, id);
    }
    if context.kind != FallKind::None
        && !strider_in_lava
        && context.on_ground
        && dust_distance > 0.0
        && let EntityRef::Stored(id) = entity
        && let Some(safe) = stored_living_safe_fall_distance(world.as_dyn(), id)
        && let Some(dust) = crate::living::tick::landing_dust(
            dust_distance,
            safe,
            context.effect_state,
            context.pos,
            context.effect_pos,
        )
    {
        crate::living::tick::queue_landing_dust(world, &dust);
    }
    let mut landing = None;
    match context.kind {
        // A no-op `checkFallDamage`: nothing at all.
        FallKind::None => {}
        // `Strider.checkFallDamage`: in lava the fall resets (no `fallOn`, no event);
        // otherwise the base landing.
        FallKind::Strider if strider_in_lava => *fall = 0.0,
        _ if context.on_ground => {
            if *fall > 0.0 {
                // The entity's own fall distance before `fallOn` (it reads the entity).
                if let EntityRef::Stored(id) = entity
                    && let Some(base) = base_mut(world, id)
                {
                    base.fall_distance = *fall;
                }
                let behaviour = world.behaviour();
                let damage = behaviour.fall_on(
                    world,
                    context.effect_state,
                    context.effect_pos,
                    entity,
                    *fall,
                );
                // `Block.fallOn` → `causeFallDamage` of the entity: its class override,
                // its own damage and the fall passed to the passengers.
                if let EntityRef::Stored(id) = entity {
                    crate::entity::mob::tick::cause_fall_damage(world, id, &damage);
                }
                // `Entity.checkFallDamage` after the block's `fallOn`: `hit_ground` at the
                // entity's position, with the supporting block's state (or the on-state).
                let hit_state = context
                    .support
                    .map_or(context.effect_state, |p| world.state(p));
                let emission = emission_context(context.emission, entity, Some(hit_state));
                world.post_game_event(
                    crate::world::game_event::GameEvent::HIT_GROUND,
                    context.pos,
                    &emission,
                );
                landing = Some(Landing {
                    pos: context.effect_pos,
                    state: context.effect_state,
                    damage,
                });
            }
            *fall = 0.0;
        }
        _ => {}
    }
    landing
}

/// The `safe_fall_distance` attribute of a stored living entity, `None` for anything else.
fn stored_living_safe_fall_distance(world: &dyn BlockWorld, id: i32) -> Option<f64> {
    let entity = world.context_ref().entities.get(id)?;
    let type_id = u16::try_from(entity.base.type_id).ok()?;
    if !plank_data::entities::entity_type(type_id)?.is_living() {
        return None;
    }
    match &entity.kind {
        EntityKind::Mob(mob) => Some(
            mob.living
                .attributes
                .value(crate::attribute::definitions::names::SAFE_FALL_DISTANCE),
        ),
        // A stored living entity of another kind has the attribute's default.
        _ => Some(3.0),
    }
}

/// 26.3 `LivingEntity.checkFallDamage`'s first step (when not in water): the fluid update,
/// with the marks of the move state (whose physics are out of the entity for the move).
fn fall_fluid_update(world: &mut dyn BlockWorld, id: i32, state: &mut MoveState) {
    let Some(mut body) = super::inside::ContactBody::of_stored(world.as_dyn(), id) else {
        return;
    };
    body.in_water = state.in_water;
    let first_tick = body.tick_count <= 1;
    super::fluid::update_body(world, &mut body, first_tick);
    state.in_water = body.in_water;
    if let Some(base) = base_mut(world, id) {
        base.motion = body.motion;
        base.fall_distance = body.fall_distance;
    }
}

/// `Entity.applyMovementEmissionAndPlaySound` for the stored entity `id` after its move of
/// `movement` from `effect_pos` (the legacy on-position) to `pos`: the step cadence
/// (`moveDist`/`nextStep`), the swim fallback and the flap branch. Returns whether the flap
/// branch ran (a species decides whether it flapped).
#[allow(
    clippy::too_many_arguments,
    reason = "vanilla's method reads the move and the entity"
)]
fn apply_movement_emission(
    world: &mut dyn BlockWorld,
    id: i32,
    state: &mut MoveState,
    facts: &MoveFacts,
    movement: Vec3,
    effect_pos: BlockPos,
    effect_state: u16,
    pos: Vec3,
    on_ground: bool,
) -> bool {
    use crate::world::game_event::GameEvent;

    let emission = facts.emission;
    // Every emission that plays sounds posts events too.
    if !emission.events || emission.is_passenger {
        return false;
    }
    let supporting_pos = support::on_pos(
        world.as_dyn(),
        pos,
        state.support.block,
        support::ON_POS_OFFSET,
    );
    let supporting_state = world.state(supporting_pos);
    let climbable =
        |state: u16| in_tag(state, "minecraft:climbable") || name(state) == "minecraft:powder_snow";
    let walk = f64::from(0.6_f32);
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float distances")]
    let (length, lateral) = (
        (length_sqr(movement).sqrt() * walk) as f32,
        ((movement.x * movement.x + movement.z * movement.z).sqrt() * walk) as f32,
    );
    state.move_dist += if climbable(supporting_state) {
        length
    } else {
        lateral
    };
    state.fly_dist += length;
    let mut flap = false;
    if state.move_dist > state.next_step && !plank_data::blocks::is_air(supporting_state) {
        let only = supporting_pos == effect_pos;
        let mut produced = vibration_and_sound_effects(
            world,
            id,
            emission,
            effect_state,
            effect_pos,
            only,
            movement,
            on_ground,
            pos,
            emission.sounds.then_some(&mut state.chime),
        );
        if !only {
            produced |= vibration_and_sound_effects(
                world,
                id,
                emission,
                supporting_state,
                supporting_pos,
                emission.events,
                movement,
                on_ground,
                pos,
                None,
            );
        }
        if produced {
            state.next_step = next_step(state.move_dist, emission.stride);
        } else if state.in_water {
            state.next_step = next_step(state.move_dist, emission.stride);
            if emission.sounds {
                step_sounds::play_swim_sound(world, id);
            }
            if emission.events {
                let context = emission_context(emission, EntityRef::Stored(id), None);
                world.post_game_event(GameEvent::SWIM, pos, &context);
            }
        }
    } else if plank_data::blocks::is_air(supporting_state) {
        flap = true;
        if emission.events && is_flapping(emission, state, on_ground) {
            // `onFlap`: the species' flap sound (the parrot's fly), before the game event.
            if let Some(sound) = emission.flap_sound {
                play_entity_sound(world, id, sound, pos, 0.15, 1.0);
            }
            let context = emission_context(emission, EntityRef::Stored(id), None);
            world.post_game_event(GameEvent::FLAP, pos, &context);
        }
    }
    flap
}

/// `Entity.playSound(sound, volume, pitch)` at the stored entity `id`: in its category,
/// unless it is silent.
fn play_entity_sound(
    world: &mut dyn BlockWorld,
    id: i32,
    sound: u32,
    pos: Vec3,
    volume: f32,
    pitch: f32,
) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if entity.base.silent {
        return;
    }
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let source = mob.sound_source();
    world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::Sound {
            sound,
            source,
            pos,
            volume,
            pitch,
            except: None,
        });
}

/// `Entity.nextStep()`: `(int) moveDist + 1`, or the type's own stride past `moveDist`.
fn next_step(move_dist: f32, stride: Option<f32>) -> f32 {
    if let Some(stride) = stride {
        return move_dist + stride;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    let walked = move_dist as i32;
    #[allow(clippy::cast_precision_loss, reason = "a small walked distance")]
    let next = walked as f32 + 1.0;
    next
}

/// `Entity.isFlapping()` for the emission's flap rule; a distance flap moves `nextFlap` on.
fn is_flapping(emission: MovementEmissionFacts, state: &mut MoveState, on_ground: bool) -> bool {
    match emission.flap {
        FlapRule::Never => false,
        FlapRule::Airborne => !on_ground,
        FlapRule::Every { period, offset } => {
            period > 0 && emission.tick_count.wrapping_add(offset).rem_euclid(period) == 0
        }
        FlapRule::AirborneEvery { period, offset } => {
            !on_ground
                && period > 0
                && emission.tick_count.wrapping_add(offset).rem_euclid(period) == 0
        }
        FlapRule::ByDistance => {
            let next = state.next_flap.unwrap_or(1.0);
            if state.fly_dist > next {
                state.next_flap = Some(state.fly_dist + emission.flap_speed / 2.0);
                true
            } else {
                false
            }
        }
    }
}

/// `Entity.vibrationAndSoundEffectsFromBlock`: a non-air block under an entity that stands,
/// climbs, crouches still or rides rails (and is not swimming) is a step; posts `step` when
/// `vibrate`, and plays the step sound and the amethyst chime when `chime` carries the
/// chime's memory (the first call of an emission with sounds).
#[allow(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "vanilla's method reads the entity and the block"
)]
fn vibration_and_sound_effects(
    world: &mut dyn BlockWorld,
    id: i32,
    emission: MovementEmissionFacts,
    block_state: u16,
    block_pos: BlockPos,
    vibrate: bool,
    movement: Vec3,
    on_ground: bool,
    pos: Vec3,
    chime: Option<&mut step_sounds::Chime>,
) -> bool {
    if plank_data::blocks::is_air(block_state) {
        return false;
    }
    let climbable =
        in_tag(block_state, "minecraft:climbable") || name(block_state) == "minecraft:powder_snow";
    if (on_ground
        || climbable
        || emission.is_crouching && movement.y == 0.0
        || emission.is_on_rails)
        && !emission.is_swimming
    {
        if let Some(chime) = chime {
            step_sounds::play_step_sound(world, id, block_pos, block_state);
            step_sounds::play_chime(world, id, block_state, chime);
        }
        if vibrate {
            let context = emission_context(emission, EntityRef::Stored(id), Some(block_state));
            world.post_game_event(
                crate::world::game_event::GameEvent::STEP,
                // `this.position()`, the feet after the move.
                pos,
                &context,
            );
        }
        true
    } else {
        false
    }
}

/// The context of an event of the emission: the source with its flags and, for a block, its
/// state.
fn emission_context(
    emission: MovementEmissionFacts,
    source: EntityRef,
    state: Option<u16>,
) -> crate::world::game_event::GameEventContext {
    let context =
        crate::world::game_event::GameEventContext::of(source).with_flags(emission.source_flags());
    match state {
        Some(state) => context.with_state(state),
        None => context,
    }
}

/// `restituteMovementAfterCollisions`: the motion after a collision, and whether it bounced.
#[allow(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "vanilla's collision facts"
)]
fn restitute(
    facts: &MoveFacts,
    current: Vec3,
    movement: Vec3,
    x_collision: bool,
    z_collision: bool,
    vertical: bool,
    below: bool,
    effect_state: u16,
) -> (Vec3, bool) {
    let mut restitution = if facts.suppresses_bounce {
        0.0
    } else {
        facts.bounciness
    };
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
            restitution = if !(-current.y <= facts.gravity)
                && !facts.suppresses_bounce
                && !in_tag(effect_state, "minecraft:suppresses_bounce")
            {
                restitution.max(block_bounciness(effect_state, facts.living))
            } else {
                0.0
            };
        }
        let (compensation, drag) = if restitution > 0.0 {
            let portion = movement.y / current.y;
            bounced = true;
            (
                portion * facts.gravity,
                lerp(portion, 1.0, f64::from(facts.air_drag)),
            )
        } else {
            (0.0, 1.0)
        };
        after.y = (compensation - current.y) * drag * restitution;
    }
    (after, bounced)
}

/// `getBlockBounciness`: the block's restitution, × 0.8 (as floats) for a non-living entity.
fn block_bounciness(state: u16, living: bool) -> f64 {
    let restitution = support::bounce_restitution(state);
    f64::from(if living {
        restitution
    } else {
        restitution * 0.8
    })
}

/// `getBlockSpeedFactor`: the factor of the block at the position (water and bubble columns
/// count as themselves), else of the block below that affects the movement.
pub fn block_speed_factor(
    world: &dyn BlockWorld,
    pos: Vec3,
    supporting: Option<BlockPos>,
    facts: &MoveFacts,
) -> f32 {
    let here = world.state(floor_pos(pos));
    let factor = support::speed_factor(here);
    let is_fluid_block = matches!(
        plank_data::blocks::block_of_state(here).map(|b| b.name),
        Some("minecraft:water" | "minecraft:bubble_column")
    );
    #[allow(clippy::float_cmp, reason = "vanilla compares with 1.0 exactly")]
    if !is_fluid_block && factor == 1.0 {
        let below = support::on_pos(world, pos, supporting, facts.below_offset);
        return support::speed_factor(world.state(below));
    }
    factor
}

/// The ground friction of an item, orb or TNT after its move: the air drag, × the friction of
/// the block below that affects the movement when on the ground (as floats).
pub fn ground_friction(
    world: &dyn BlockWorld,
    base: &EntityBase,
    state: &MoveState,
    facts: &MoveFacts,
) -> f32 {
    if !base.on_ground {
        return facts.air_drag;
    }
    let below = support::on_pos(world, base.pos, state.support.block, facts.below_offset);
    facts.air_drag * support::friction(world.state(below))
}

/// `limitPistonMovement`: the piston's share of `vec` this game tick, ±0.51 per axis.
fn limit_piston_movement(game_time: i64, state: &mut MoveState, vec: Vec3) -> Vec3 {
    if length_sqr(vec) <= 1.0e-7 {
        return vec;
    }
    if game_time != state.piston_deltas_game_time {
        state.piston_deltas = [0.0; 3];
        state.piston_deltas_game_time = game_time;
    }
    let mut restrict = |axis: usize, amount: f64| {
        let clamped = (amount + state.piston_deltas[axis]).clamp(-0.51, 0.51);
        let allowed = clamped - state.piston_deltas[axis];
        state.piston_deltas[axis] = clamped;
        allowed
    };
    let tiny = |v: f64| v.abs() <= f64::from(1.0e-5_f32);
    if vec.x != 0.0 {
        let x = restrict(0, vec.x);
        if tiny(x) {
            Vec3::ZERO
        } else {
            Vec3::new(x, 0.0, 0.0)
        }
    } else if vec.y != 0.0 {
        let y = restrict(1, vec.y);
        if tiny(y) {
            Vec3::ZERO
        } else {
            Vec3::new(0.0, y, 0.0)
        }
    } else if vec.z != 0.0 {
        let z = restrict(2, vec.z);
        if tiny(z) {
            Vec3::ZERO
        } else {
            Vec3::new(0.0, 0.0, z)
        }
    } else {
        Vec3::ZERO
    }
}

/// The fall-distance ray of `Entity.move`: from `pos` along `movement` for at most 8 blocks,
/// stopped by `#fall_damage_resetting` blocks (as full cubes) and water (its fluid box).
fn fall_reset_ray_hits(world: &dyn BlockWorld, pos: Vec3, movement: Vec3) -> bool {
    let length = length_sqr(movement).sqrt();
    let distance = length.min(8.0);
    let scale = distance / length;
    let to = Vec3::new(
        pos.x + movement.x * scale,
        pos.y + movement.y * scale,
        pos.z + movement.z * scale,
    );
    let mut hit = false;
    walk_cells(pos, to, |cell| {
        let state = world.state(cell);
        if plank_data::blocks::is_air(state) {
            return false;
        }
        let origin = [f64::from(cell.x), f64::from(cell.y), f64::from(cell.z)];
        if in_tag(state, "minecraft:fall_damage_resetting") {
            let full = [
                origin[0],
                origin[1],
                origin[2],
                origin[0] + 1.0,
                origin[1] + 1.0,
                origin[2] + 1.0,
            ];
            if segment_hits(pos, to, &full) {
                hit = true;
                return true;
            }
        }
        let fluid = fluid_state(state);
        if fluid.is_water() {
            let height = f64::from(fluid.height(world, cell));
            let water = [
                origin[0],
                origin[1],
                origin[2],
                origin[0] + 1.0,
                origin[1] + height,
                origin[2] + 1.0,
            ];
            if segment_hits(pos, to, &water) {
                hit = true;
                return true;
            }
        }
        false
    });
    hit
}

/// `BlockGetter.traverseBlocks`: the cells along `from` → `to` (both lengthened by 1e-7 of the
/// segment), in order, until `visit` answers `true`.
fn walk_cells(from: Vec3, to: Vec3, mut visit: impl FnMut(BlockPos) -> bool) {
    if from == to {
        return;
    }
    let lerp_v = |t: f64, a: f64, b: f64| a + t * (b - a);
    let start = [
        lerp_v(-1.0e-7, from.x, to.x),
        lerp_v(-1.0e-7, from.y, to.y),
        lerp_v(-1.0e-7, from.z, to.z),
    ];
    let end = [
        lerp_v(-1.0e-7, to.x, from.x),
        lerp_v(-1.0e-7, to.y, from.y),
        lerp_v(-1.0e-7, to.z, from.z),
    ];
    let mut cell = start.map(super::collide::floor);
    if visit(BlockPos::new(cell[0], cell[1], cell[2])) {
        return;
    }
    let d = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
    let sign = d.map(|v| {
        if v > 0.0 {
            1
        } else if v < 0.0 {
            -1
        } else {
            0
        }
    });
    let step = [0, 1, 2].map(|a| {
        if sign[a] == 0 {
            f64::MAX
        } else {
            f64::from(sign[a]) / d[a]
        }
    });
    let mut t = [0, 1, 2].map(|a| {
        let frac = start[a] - start[a].floor();
        step[a] * if sign[a] > 0 { 1.0 - frac } else { frac }
    });
    while t[0] <= 1.0 || t[1] <= 1.0 || t[2] <= 1.0 {
        let axis = if t[0] < t[1] {
            if t[0] < t[2] { 0 } else { 2 }
        } else if t[1] < t[2] {
            1
        } else {
            2
        };
        cell[axis] += sign[axis];
        t[axis] += step[axis];
        if visit(BlockPos::new(cell[0], cell[1], cell[2])) {
            return;
        }
    }
}

/// Whether the segment `from` → `to` meets the closed box `b`.
fn segment_hits(from: Vec3, to: Vec3, b: &Aabb) -> bool {
    let p = [from.x, from.y, from.z];
    let d = [to.x - from.x, to.y - from.y, to.z - from.z];
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    for a in 0..3 {
        if d[a] == 0.0 {
            if p[a] < b[a] || p[a] > b[a + 3] {
                return false;
            }
            continue;
        }
        let t1 = (b[a] - p[a]) / d[a];
        let t2 = (b[a + 3] - p[a]) / d[a];
        low = low.max(t1.min(t2));
        high = high.min(t1.max(t2));
        if low > high {
            return false;
        }
    }
    true
}

/// `Entity.moveTowardsClosestSpace(x, y, z)` of the stored entity `id`, with the entity
/// random: the motion along the axis of the nearest neighbour (north, south, west, east, up;
/// the first nearest wins) whose collision shape is not a full block becomes 0.1–0.3 towards
/// it, the other axes × 0.75.
pub fn move_towards_closest_space(world: &mut dyn BlockWorld, id: i32, at: Vec3) {
    let Some(motion) = base(world, id).map(|b| b.motion) else {
        return;
    };
    let cell = floor_pos(at);
    let delta = [
        at.x - f64::from(cell.x),
        at.y - f64::from(cell.y),
        at.z - f64::from(cell.z),
    ];
    // (axis, step) for north, south, west, east, up.
    let directions: [(usize, i32); 5] = [(2, -1), (2, 1), (0, -1), (0, 1), (1, 1)];
    let mut best = (1_usize, 1_i32);
    let mut closest = f64::MAX;
    for (axis, step) in directions {
        let mut neighbour = [cell.x, cell.y, cell.z];
        neighbour[axis] += step;
        let neighbour = BlockPos::new(neighbour[0], neighbour[1], neighbour[2]);
        let full =
            plank_data::physics::state(world.state(neighbour)).is_some_and(|p| p.full_collision);
        if full {
            continue;
        }
        let oriented = if step > 0 {
            1.0 - delta[axis]
        } else {
            delta[axis]
        };
        if oriented < closest {
            closest = oriented;
            best = (axis, step);
        }
    }
    let speed = world.context().entity_random.next_float() * 0.2 + 0.1;
    let step = if best.1 > 0 { 1.0_f32 } else { -1.0 };
    let toward = f64::from(step * speed);
    let scaled = Vec3::new(motion.x * 0.75, motion.y * 0.75, motion.z * 0.75);
    let new_motion = match best.0 {
        0 => Vec3::new(toward, scaled.y, scaled.z),
        1 => Vec3::new(scaled.x, toward, scaled.z),
        _ => Vec3::new(scaled.x, scaled.y, toward),
    };
    if let Some(base) = base_mut(world, id) {
        base.motion = new_motion;
    }
}

/// The fields of the base [`move_with`] reads as they were before the move.
struct StartFacts {
    pos: Vec3,
    on_ground: bool,
    fall_distance: f64,
    width: f32,
    height: f32,
}

/// The box of `base` moved to `pos`.
fn moved_box(width: f32, height: f32, pos: Vec3) -> Aabb {
    let half = f64::from(width) / 2.0;
    let height = f64::from(height);
    [
        pos.x - half,
        pos.y,
        pos.z - half,
        pos.x + half,
        pos.y + height,
        pos.z + half,
    ]
}

fn floor_pos(v: Vec3) -> BlockPos {
    BlockPos::new(
        super::collide::floor(v.x),
        super::collide::floor(v.y),
        super::collide::floor(v.z),
    )
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn length_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.y * v.y + v.z * v.z
}

/// `Mth.equal`: within 1e-5 (a float literal).
fn mth_equal(a: f64, b: f64) -> bool {
    (b - a).abs() < f64::from(1.0e-5_f32)
}

/// `Mth.lerp(t, a, b)`.
fn lerp(t: f64, a: f64, b: f64) -> f64 {
    a + t * (b - a)
}

#[cfg(test)]
mod tests {
    use plank_types::{BlockPos, Vec3};

    use super::*;
    use crate::entity::orb::ExperienceOrb;
    use crate::entity::physics::collide::{
        collide, collide_entity, find_free_position as free_position, no_collision,
    };
    use crate::entity::physics::shapes::{
        CollisionContext, FULL_BLOCK, collision_shape_for, default_collision_shape,
    };
    use crate::entity::physics::support::{
        Support, check_supporting_block, friction, jump_factor, on_pos, speed_factor,
    };
    use crate::entity::{Entity, EntityBase, EntityKind};
    use crate::world::BlockWorld;
    use crate::world::game_event::{DeliveryMode, GameEvent, ListenerEntry};
    use crate::world::memory::MemoryWorld;

    fn st(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    fn put(world: &mut MemoryWorld, x: i32, y: i32, z: i32, name: &str) {
        world.put(BlockPos::new(x, y, z), st(name));
    }

    /// A stone floor at `y` over `x0..=x1`, `z0..=z1`.
    fn floor(world: &mut MemoryWorld, y: i32, (x0, x1): (i32, i32), (z0, z1): (i32, i32)) {
        for x in x0..=x1 {
            for z in z0..=z1 {
                put(world, x, y, z, "minecraft:stone");
            }
        }
    }

    /// A stored entity (an orb record: the kind does not matter to `Entity.move`).
    fn spawn(world: &mut MemoryWorld, pos: Vec3, size: f32, motion: Vec3) -> i32 {
        let id = world.context().entity_ids.next();
        let mut base = EntityBase::new(id, 0, 0, pos, size, size);
        base.motion = motion;
        world.context().entities.add(Entity {
            base,
            kind: EntityKind::ExperienceOrb(ExperienceOrb::new(1)),
        });
        id
    }

    fn base_of(world: &MemoryWorld, id: i32) -> &EntityBase {
        &world.context_ref().entities.get(id).unwrap().base
    }

    fn item_facts() -> MoveFacts {
        MoveFacts::for_kind(MotionKind::Item, false)
    }

    fn entity_ctx() -> CollisionContext {
        CollisionContext {
            entity: Some(EntityRef::Stored(1)),
            entity_bottom: 0.0,
            ..CollisionContext::empty()
        }
    }

    /// A box `size` wide and high with its bottom centre at `(x, y, z)`.
    fn box_at(x: f64, y: f64, z: f64, size: f64) -> Aabb {
        let h = size / 2.0;
        [x - h, y, z - h, x + h, y + size, z + h]
    }

    fn self_move(
        world: &mut MemoryWorld,
        id: i32,
        state: &mut MoveState,
        delta: Vec3,
    ) -> MoveOutcome {
        move_with(world, id, state, &item_facts(), MoverType::SelfMove, delta)
    }

    #[test]
    fn axis_order_y_then_larger_lateral() {
        let mut world = MemoryWorld::new();
        floor(&mut world, -1, (-1, 3), (-1, 3));
        put(&mut world, 1, 0, 1, "minecraft:stone");
        let ctx = CollisionContext::empty();
        let aabb = [0.6, 0.0, 0.6, 0.9, 0.3, 0.9];
        // X is larger: X moves first (free), then Z hits the block.
        let m = collide(&world, &aabb, Vec3::new(0.5, -0.5, 0.4), &ctx, 0.0);
        assert_eq!(m.y, 0.0, "Y first: the floor stops the fall");
        assert!((m.x - 0.5).abs() < 1e-12);
        assert!((m.z - 0.1).abs() < 1e-9, "{m:?}");
        // Z is larger: Z first (free), then X hits.
        let m = collide(&world, &aabb, Vec3::new(0.4, -0.5, 0.5), &ctx, 0.0);
        assert!((m.z - 0.5).abs() < 1e-12);
        assert!((m.x - 0.1).abs() < 1e-9, "{m:?}");
        // Equal magnitudes: X first.
        let m = collide(&world, &aabb, Vec3::new(0.5, 0.0, 0.5), &ctx, 0.0);
        assert!(
            (m.x - 0.5).abs() < 1e-12 && (m.z - 0.1).abs() < 1e-9,
            "{m:?}"
        );
    }

    #[test]
    fn clip_epsilons() {
        let mut world = MemoryWorld::new();
        floor(&mut world, -1, (12, 17), (-1, 1));
        for y in 0..2 {
            for z in -1..=1 {
                put(&mut world, 16, y, z, "minecraft:stone");
            }
        }
        let ctx = CollisionContext::empty();
        let east = Vec3::new(0.1, 0.0, 0.0);
        // Touching: no movement at all.
        let m = collide(&world, &box_at(15.875, 0.0, 0.5, 0.25), east, &ctx, 0.0);
        assert_eq!(m.x, 0.0);
        // 1e-7 short: Moonrise lets the box close the gap (no rounding to zero) ...
        let m = collide(
            &world,
            &box_at(15.874_999_9, 0.0, 0.5, 0.25),
            east,
            &ctx,
            0.0,
        );
        assert!(m.x > 0.0 && m.x < 2.0e-7, "{m:?}");
        // ... and 1e-7 into the wall it passes through.
        let m = collide(
            &world,
            &box_at(15.875_000_1, 0.0, 0.5, 0.25),
            east,
            &ctx,
            0.0,
        );
        assert_eq!(m.x, 0.1);
        // The move itself: both stay exactly where they were, lateral motion zeroed (S7).
        for x in [15.875, 15.874_999_9] {
            let id = spawn(&mut world, Vec3::new(x, 0.0, 0.5), 0.25, east);
            let out = self_move(&mut world, id, &mut MoveState::default(), east);
            let base = base_of(&world, id);
            assert!(!out.moved);
            assert_eq!(base.pos.x, x);
            assert_eq!(base.motion.x, 0.0);
            assert!(base.horizontal_collision && !base.vertical_collision);
        }
        // A vertical collision is exact; resting on the floor stops the Y motion.
        let down = Vec3::new(0.0, -0.04, 0.0);
        let id = spawn(&mut world, Vec3::new(14.5, 0.0, 0.5), 0.25, down);
        let mut state = MoveState::default();
        self_move(&mut world, id, &mut state, down);
        let base = base_of(&world, id);
        assert!(base.vertical_collision && base.vertical_collision_below && base.on_ground);
        assert_eq!(base.motion.y, 0.0);
        assert_eq!(state.support.block, Some(BlockPos::new(14, -1, 0)));
    }

    #[test]
    fn step_up_candidates() {
        let mut world = MemoryWorld::new();
        floor(&mut world, -1, (-1, 3), (-1, 2));
        put(&mut world, 1, 0, 0, "minecraft:stone_slab");
        put(&mut world, 1, 0, 1, "minecraft:stone");
        let ctx = CollisionContext::empty();
        let aabb = [0.1, 0.0, 0.2, 0.7, 1.8, 0.8];
        let delta = Vec3::new(0.5, -0.08, 0.0);
        // No step height (items, orbs, TNT, falling blocks): stopped at the slab.
        let m = collide_entity(&world, &aabb, delta, &ctx, 0.0, true);
        assert!((m.x - 0.3).abs() < 1e-9 && m.y == 0.0, "{m:?}");
        // 0.6: the slab top (0.5) is the first candidate that gains distance.
        let m = collide_entity(&world, &aabb, delta, &ctx, 0.6, true);
        assert!(
            (m.x - 0.5).abs() < 1e-9 && (m.y - 0.5).abs() < 1e-9,
            "{m:?}"
        );
        // A full block (1.0 high) is out of reach.
        let full = [0.1, 0.0, 1.2, 0.7, 1.8, 1.8];
        let m = collide_entity(&world, &full, delta, &ctx, 0.6, true);
        assert!((m.x - 0.3).abs() < 1e-9 && m.y == 0.0, "{m:?}");
        // Neither on the ground nor landing: no step.
        let flying = [0.1, 0.2, 0.2, 0.7, 2.0, 0.8];
        let m = collide_entity(&world, &flying, Vec3::new(0.5, 0.0, 0.0), &ctx, 0.6, false);
        assert!((m.x - 0.3).abs() < 1e-9 && m.y == 0.0, "{m:?}");
    }

    #[test]
    fn supporting_block_under_edges() {
        let mut world = MemoryWorld::new();
        put(&mut world, 0, -1, 0, "minecraft:stone");
        put(&mut world, 1, -1, 0, "minecraft:stone");
        let ctx = CollisionContext::empty();
        let check = |world: &MemoryWorld, x: f64, support: &mut Support, movement: Option<Vec3>| {
            let pos = Vec3::new(x, 0.0, 0.5);
            let aabb = box_at(x, 0.0, 0.5, 0.6);
            check_supporting_block(world, &ctx, support, &aabb, pos, true, movement);
            support.block
        };
        // The nearest block centre wins.
        let found = check(&world, 0.9, &mut Support::default(), None);
        assert_eq!(found, Some(BlockPos::new(0, -1, 0)));
        // A tie goes to the greater position.
        let found = check(&world, 1.0, &mut Support::default(), None);
        assert_eq!(found, Some(BlockPos::new(1, -1, 0)));
        // Over the edge with nothing below: the slab moved back by the lateral movement.
        world.put(BlockPos::new(1, -1, 0), 0);
        let back = Some(Vec3::new(0.3, 0.0, 0.0));
        let mut support = Support::default();
        assert_eq!(
            check(&world, 1.35, &mut support, back),
            Some(BlockPos::new(0, -1, 0))
        );
        assert!(!support.on_ground_no_blocks);
        // Already on "no block": no retry.
        let mut support = Support {
            block: None,
            on_ground_no_blocks: true,
        };
        assert_eq!(check(&world, 1.35, &mut support, back), None);
        assert!(support.on_ground_no_blocks);
        // Not on the ground: forgotten.
        let mut support = Support {
            block: Some(BlockPos::new(0, -1, 0)),
            on_ground_no_blocks: false,
        };
        let aabb = box_at(0.5, 0.0, 0.5, 0.6);
        let pos = Vec3::new(0.5, 0.0, 0.5);
        check_supporting_block(&world, &ctx, &mut support, &aabb, pos, false, None);
        assert_eq!(support.block, None);
    }

    #[test]
    fn fall_distance_clip_reset() {
        let fall = |marker: Option<&str>| {
            let mut world = MemoryWorld::new();
            floor(&mut world, -1, (-1, 1), (-1, 1));
            if let Some(name) = marker {
                put(&mut world, 0, 1, 0, name);
            }
            let delta = Vec3::new(0.0, -1.5, 0.0);
            let id = spawn(&mut world, Vec3::new(0.5, 3.0, 0.5), 0.25, delta);
            world
                .context()
                .entities
                .get_mut(id)
                .unwrap()
                .base
                .fall_distance = 5.0;
            self_move(&mut world, id, &mut MoveState::default(), delta);
            base_of(&world, id).fall_distance
        };
        assert_eq!(fall(None), 6.5);
        // The 8-block ray meets a `#fall_damage_resetting` block, or water: reset, then the
        // move's own 1.5 counts.
        assert_eq!(fall(Some("minecraft:cobweb")), 1.5);
        assert_eq!(fall(Some("minecraft:water")), 1.5);
        // A move shorter than a block never resets.
        let mut world = MemoryWorld::new();
        put(&mut world, 0, 1, 0, "minecraft:cobweb");
        let delta = Vec3::new(0.0, -0.9, 0.0);
        let id = spawn(&mut world, Vec3::new(0.5, 2.5, 0.5), 0.25, delta);
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .fall_distance = 5.0;
        self_move(&mut world, id, &mut MoveState::default(), delta);
        let fallen = base_of(&world, id).fall_distance;
        assert_eq!(fallen, 5.0 + f64::from(0.9_f32));
        // In water the fall does not count; landing runs `fall_on` and resets it.
        let mut world = MemoryWorld::new();
        floor(&mut world, -1, (-1, 1), (-1, 1));
        let delta = Vec3::new(0.0, -0.3, 0.0);
        let id = spawn(&mut world, Vec3::new(0.5, 0.2, 0.5), 0.25, delta);
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .fall_distance = 2.0;
        let mut state = MoveState {
            in_water: true,
            ..MoveState::default()
        };
        let out = self_move(&mut world, id, &mut state, delta);
        assert_eq!(base_of(&world, id).fall_distance, 0.0);
        let landing = out.landing.unwrap();
        assert_eq!(landing.pos, BlockPos::new(0, -1, 0));
        assert_eq!(landing.damage, FallDamage::plain(2.0));
    }

    /// 26.4 `EntityFluidInteraction`: a fluid touched while moving zeroes the fall for a
    /// multiplier of 0 (water); lava halves it while inside. 26.3 keeps the fall. 26.4 runs
    /// the multiplier in the block effects pass, not in the move.
    #[test]
    fn fall_through_water_zeroes_only_in_26_4() {
        use plank_data::GameVersion;

        let fall = |name: &str, version: GameVersion| {
            plank_data::game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                put(&mut world, 0, 1, 0, name);
                let delta = Vec3::new(0.0, -0.9, 0.0);
                let start = Vec3::new(0.5, 2.5, 0.5);
                // A move shorter than a block, so the 26.3 clip ray never runs; the walk
                // enters the fluid block and the box ends in it.
                let id = spawn(&mut world, start, 0.25, delta);
                world
                    .context()
                    .entities
                    .get_mut(id)
                    .unwrap()
                    .base
                    .fall_distance = 5.0;
                let mut state = MoveState::default();
                self_move(&mut world, id, &mut state, delta);
                if version == GameVersion::V26_4 {
                    // The fluid update keeps the heights on the body; the block effects
                    // pass runs the fall step.
                    crate::entity::physics::fluid::update_fluid_state(
                        &mut world,
                        EntityRef::Stored(id),
                    );
                    let pos = base_of(&world, id).pos;
                    let movements: Vec<(Vec3, Vec3)> = state
                        .take_movements(start, pos)
                        .iter()
                        .map(|m| (m.from, m.to))
                        .collect();
                    crate::entity::physics::inside::apply_effects_from_blocks(
                        &mut world,
                        EntityRef::Stored(id),
                        &movements,
                    );
                }
                base_of(&world, id).fall_distance
            })
        };
        let kept = 5.0 + f64::from(0.9_f32);
        // Water zeroes in 26.4 only.
        assert_eq!(fall("minecraft:water", GameVersion::V26_3), kept);
        assert_eq!(fall("minecraft:water", GameVersion::V26_4), 0.0);
        // Lava's multiplier is 0.5: it halves instead of zeroing.
        assert_eq!(fall("minecraft:lava", GameVersion::V26_3), kept);
        assert!((fall("minecraft:lava", GameVersion::V26_4) - kept * 0.5).abs() < 1e-6);
    }

    /// The client vehicle fall of the stored `id`: the fall distance after it, the landing
    /// and the supporting block it left on the record.
    fn client_fall(
        world: &mut MemoryWorld,
        id: i32,
        movement: Vec3,
        on_ground: bool,
    ) -> (
        f64,
        Option<crate::entity::physics::movement::Landing>,
        Option<BlockPos>,
    ) {
        let landing =
            crate::entity::physics::inside::client_vehicle_fall(world, id, movement, on_ground);
        let base = base_of(world, id);
        (base.fall_distance, landing, base.physics.support.block)
    }

    /// The move-vehicle fall path runs in both versions: the fall grows by the client
    /// movement, the landing is made and the distance resets (26.3 in the move, 26.4 in the
    /// block effects pass, but one path for the packet).
    #[test]
    fn client_vehicle_fall_runs_in_both_versions() {
        use plank_data::{GameVersion, game_data};

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                floor(&mut world, -1, (-2, 2), (-2, 2));
                // At the landing position, as the vehicle is after its move.
                let id = spawn(&mut world, Vec3::new(0.5, 0.0, 0.5), 0.5, Vec3::ZERO);
                {
                    let base = &mut world.context().entities.get_mut(id).unwrap().base;
                    base.on_ground = true;
                    base.fall_distance = 3.0;
                }
                let (fall, landing, support) =
                    client_fall(&mut world, id, Vec3::new(0.0, -1.5, 0.0), true);
                assert_eq!(support, Some(BlockPos::new(0, -1, 0)), "{version:?}");
                assert_eq!(
                    landing.unwrap().damage,
                    FallDamage::plain(4.5),
                    "{version:?}"
                );
                assert_eq!(fall, 0.0, "{version:?}");
            });
        }
    }

    /// The skip is `touchingUnloadedChunk` of the box, not whether the block below is
    /// loaded: at a chunk border the floor under the entity is loaded but the neighbour
    /// chunk (within one block of the box) is not, so nothing runs.
    #[test]
    fn client_vehicle_fall_skips_a_box_touching_an_unloaded_chunk() {
        let mut world = MemoryWorld::new();
        floor(&mut world, -1, (-2, 18), (-2, 2));
        // A box from 15.25 to 15.75: grown by one it reaches chunk 1, but the floor under it
        // is in chunk 0.
        let id = spawn(&mut world, Vec3::new(15.5, 0.0, 0.5), 0.5, Vec3::ZERO);
        {
            let base = &mut world.context().entities.get_mut(id).unwrap().base;
            base.on_ground = true;
            base.fall_distance = 3.0;
        }
        world.unload(plank_types::ChunkPos::new(1, 0));
        let (fall, landing, _) = client_fall(&mut world, id, Vec3::new(0.0, -1.5, 0.0), true);
        assert_eq!((fall, landing), (3.0, None));
        // The same box with the chunk loaded lands.
        let mut world = MemoryWorld::new();
        floor(&mut world, -1, (-2, 18), (-2, 2));
        let id = spawn(&mut world, Vec3::new(15.5, 0.0, 0.5), 0.5, Vec3::ZERO);
        {
            let base = &mut world.context().entities.get_mut(id).unwrap().base;
            base.on_ground = true;
            base.fall_distance = 3.0;
        }
        let (_, landing, _) = client_fall(&mut world, id, Vec3::new(0.0, -1.5, 0.0), true);
        assert!(landing.is_some());
    }

    /// The supporting block is checked again from the packet's ground flag and movement,
    /// at the new position: the floor it moved over is the one it lands on.
    #[test]
    fn client_vehicle_fall_rechecks_the_supporting_block() {
        let mut world = MemoryWorld::new();
        floor(&mut world, -1, (2, 4), (-2, 2));
        let id = spawn(&mut world, Vec3::new(2.5, 0.0, 0.5), 0.5, Vec3::ZERO);
        let (_, _, support) = client_fall(&mut world, id, Vec3::new(2.0, -1.5, 0.0), true);
        assert_eq!(support, Some(BlockPos::new(2, -1, 0)));
        // Not on the ground: no supporting block is kept.
        let (_, _, support) = client_fall(&mut world, id, Vec3::new(0.0, 0.0, 0.0), false);
        assert_eq!(support, None);
    }

    #[test]
    fn bounce_slime_bed_suppressed() {
        let bounce = |block: &str, top: f64, vy: f64| {
            let mut world = MemoryWorld::new();
            put(&mut world, 0, -1, 0, block);
            let pos = Vec3::new(0.5, -1.0 + top, 0.5);
            let delta = Vec3::new(0.0, vy, 0.0);
            let id = spawn(&mut world, pos, 0.25, delta);
            let out = self_move(&mut world, id, &mut MoveState::default(), delta);
            let base = base_of(&world, id);
            (base.motion.y, out.bounced, base.sync_position)
        };
        // Slime: 1.0 × 0.8 for a non-living entity (S7: −0.0973 → 0.0778).
        let (y, bounced, sync) = bounce("minecraft:slime_block", 1.0, -0.0973);
        assert_eq!(y, 0.0973 * f64::from(0.8_f32));
        assert!(bounced && sync);
        // Beds: 0.75 × 0.8.
        let bed_top = default_collision_shape(st("minecraft:red_bed"))
            .iter()
            .map(|b| b[4])
            .fold(0.0, f64::max);
        let (y, bounced, _) = bounce("minecraft:red_bed", bed_top, -0.5);
        assert_eq!(y, 0.5 * f64::from(0.75_f32 * 0.8_f32));
        assert!(bounced);
        // Honey suppresses the bounce; stone has no restitution; a fall no faster than gravity
        // does not bounce.
        assert_eq!(
            bounce("minecraft:honey_block", 0.9375, -0.5),
            (0.0, false, false)
        );
        assert_eq!(bounce("minecraft:stone", 1.0, -0.5), (0.0, false, false));
        assert_eq!(
            bounce("minecraft:slime_block", 1.0, -0.04),
            (0.0, false, false)
        );
        // A partial move before the landing: gravity compensation and drag by the share kept.
        let mut world = MemoryWorld::new();
        put(&mut world, 0, -1, 0, "minecraft:slime_block");
        let delta = Vec3::new(0.0, -0.6, 0.0);
        let id = spawn(&mut world, Vec3::new(0.5, 0.5, 0.5), 0.25, delta);
        self_move(&mut world, id, &mut MoveState::default(), delta);
        let portion = -0.5 / -0.6;
        let drag = 1.0 + portion * (f64::from(0.98_f32) - 1.0);
        let expected = (portion * 0.04 + 0.6) * drag * f64::from(0.8_f32);
        assert!((base_of(&world, id).motion.y - expected).abs() < 1e-12);
    }

    #[test]
    fn speed_factor_water_vs_below() {
        let mut world = MemoryWorld::new();
        put(&mut world, 0, -1, 0, "minecraft:soul_sand");
        let facts = MoveFacts::for_kind(MotionKind::PrimedTnt, false);
        let support = Some(BlockPos::new(0, -1, 0));
        // On soul sand (inside its cell, its top is 0.875): its own factor.
        let on_sand = Vec3::new(0.5, -0.125, 0.5);
        assert_eq!(block_speed_factor(&world, on_sand, support, &facts), 0.4);
        // In the air above it: the block below.
        let above = Vec3::new(0.5, 0.2, 0.5);
        assert_eq!(block_speed_factor(&world, above, None, &facts), 0.4);
        // In water above it: the water's own factor, never the block below.
        put(&mut world, 0, 0, 0, "minecraft:water");
        assert_eq!(block_speed_factor(&world, above, None, &facts), 1.0);
        // The move applies it to the lateral motion only.
        let mut world = MemoryWorld::new();
        put(&mut world, 0, -1, 0, "minecraft:honey_block");
        let delta = Vec3::new(0.1, -0.04, 0.0);
        let id = spawn(&mut world, Vec3::new(0.5, -0.0625, 0.5), 0.25, delta);
        self_move(&mut world, id, &mut MoveState::default(), delta);
        assert_eq!(base_of(&world, id).motion.x, 0.1 * f64::from(0.4_f32));
    }

    #[test]
    fn stuck_speed_cobweb_powder_snow() {
        let mut world = MemoryWorld::new();
        let id = spawn(
            &mut world,
            Vec3::new(0.5, 10.0, 0.5),
            0.25,
            Vec3::new(1.0, 1.0, 1.0),
        );
        let mut state = MoveState::default();
        state.make_stuck(Vec3::new(0.25, 0.05, 0.25));
        let out = self_move(&mut world, id, &mut state, Vec3::new(0.4, -0.4, 0.4));
        assert_eq!(out.movement, Vec3::new(0.1, -0.4 * 0.05, 0.1));
        assert_eq!(base_of(&world, id).motion, Vec3::ZERO);
        assert_eq!(state.stuck_speed_multiplier, Vec3::ZERO);
        // Powder snow's (0.9, 1.5, 0.9); a piston move is not scaled but clears it.
        state.make_stuck(Vec3::new(0.9, 1.5, 0.9));
        let piston = MoverType::Piston;
        let push = Vec3::new(0.2, 0.0, 0.0);
        let out = move_with(&mut world, id, &mut state, &item_facts(), piston, push);
        assert_eq!(out.movement, push);
        assert_eq!(state.stuck_speed_multiplier, Vec3::ZERO);
        state.make_stuck(Vec3::new(0.9, 1.5, 0.9));
        let out = self_move(&mut world, id, &mut state, Vec3::new(0.0, -0.2, 0.0));
        assert!((out.movement.y + 0.3).abs() < 1e-12);
    }

    #[test]
    fn piston_clamp_051() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let id = spawn(&mut world, Vec3::new(0.5, 10.0, 0.5), 0.25, Vec3::ZERO);
        let mut state = MoveState::default();
        let facts = item_facts();
        let push = |world: &mut MemoryWorld, state: &mut MoveState, d: Vec3| {
            move_with(world, id, state, &facts, MoverType::Piston, d).movement
        };
        let x = |v: f64| Vec3::new(v, 0.0, 0.0);
        assert_eq!(push(&mut world, &mut state, x(0.3)), x(0.3));
        let second = push(&mut world, &mut state, x(0.3));
        assert!((second.x - 0.21).abs() < 1e-12 && second.y == 0.0);
        // Nothing left this tick: no move at all.
        assert_eq!(push(&mut world, &mut state, x(0.3)), Vec3::ZERO);
        assert!((base_of(&world, id).pos.x - 1.01).abs() < 1e-12);
        // Only the first non-zero axis counts.
        let m = push(&mut world, &mut state, Vec3::new(0.0, 0.2, 0.3));
        assert_eq!(m, Vec3::new(0.0, 0.2, 0.0));
        // The next game tick starts again.
        world.set_game_time(101);
        assert_eq!(push(&mut world, &mut state, x(-0.6)), x(-0.51));
    }

    #[test]
    fn collision_context_powder_snow_scaffolding() {
        use crate::blocks::families::state::{with_bool, with_int};
        let world = MemoryWorld::new();
        let pos = BlockPos::new(0, 0, 0);
        let snow = st("minecraft:powder_snow");
        let shape = |ctx: &CollisionContext, state: u16| {
            collision_shape_for(&world, state, pos, ctx).into_owned()
        };
        assert!(shape(&CollisionContext::empty(), snow).is_empty());
        let item = entity_ctx();
        assert!(shape(&item, snow).is_empty(), "an item sinks in");
        let falling = CollisionContext {
            falling_block: true,
            ..item
        };
        assert_eq!(shape(&falling, snow), vec![FULL_BLOCK]);
        let fallen = CollisionContext {
            fall_distance: 2.6,
            ..item
        };
        assert_eq!(shape(&fallen, snow), vec![[0.0, 0.0, 0.0, 1.0, 0.9, 1.0]]);
        let boots = CollisionContext {
            walks_on_powder_snow: true,
            entity_bottom: 1.0,
            ..item
        };
        assert_eq!(shape(&boots, snow), vec![FULL_BLOCK]);
        let sneaking = CollisionContext {
            descending: true,
            ..boots
        };
        assert!(shape(&sneaking, snow).is_empty());
        let sunk = CollisionContext {
            entity_bottom: 0.5,
            ..boots
        };
        assert!(shape(&sunk, snow).is_empty());

        let scaffold = st("minecraft:scaffolding");
        let stable = default_collision_shape(scaffold).to_vec();
        assert!(stable.len() > 1, "top slab and posts");
        assert_eq!(shape(&CollisionContext::empty(), scaffold), stable);
        let on_top = CollisionContext {
            entity_bottom: 1.0,
            ..item
        };
        assert_eq!(shape(&on_top, scaffold), stable);
        // Beside it (bottom below its top): nothing for a distance-0 piece ...
        let beside = CollisionContext {
            entity_bottom: 0.5,
            ..item
        };
        assert!(shape(&beside, scaffold).is_empty());
        // ... the bottom slab of an unstable bottom piece, for an entity above the block below.
        let unstable = with_bool(with_int(scaffold, "distance", 3), "bottom", true);
        assert_eq!(
            shape(&beside, unstable),
            vec![[0.0, 0.0, 0.0, 1.0, 0.125, 1.0]]
        );
        let under = CollisionContext {
            entity_bottom: -0.5,
            ..item
        };
        assert!(shape(&under, unstable).is_empty());

        // In a move: an item falls into powder snow, a falling block lands on it.
        let mut world = MemoryWorld::new();
        put(&mut world, 0, 0, 0, "minecraft:powder_snow");
        let delta = Vec3::new(0.0, -0.3, 0.0);
        let item = spawn(&mut world, Vec3::new(0.5, 1.0, 0.5), 0.25, delta);
        self_move(&mut world, item, &mut MoveState::default(), delta);
        assert!((base_of(&world, item).pos.y - 0.7).abs() < 1e-12);
        let block = spawn(&mut world, Vec3::new(0.5, 1.0, 0.5), 0.98, delta);
        let facts = MoveFacts::for_kind(MotionKind::FallingBlock, false);
        let mut state = MoveState::default();
        move_with(
            &mut world,
            block,
            &mut state,
            &facts,
            MoverType::SelfMove,
            delta,
        );
        assert_eq!(base_of(&world, block).pos.y, 1.0);
        assert!(base_of(&world, block).on_ground);
    }

    #[test]
    fn move_towards_closest_space() {
        let mut world = MemoryWorld::new();
        for (x, y, z) in [(0, 0, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (0, 1, 0)] {
            put(&mut world, x, y, z, "minecraft:stone");
        }
        let id = spawn(
            &mut world,
            Vec3::new(0.5, 0.25, 0.5),
            0.25,
            Vec3::new(0.4, 0.4, 0.4),
        );
        let inside = base_of(&world, id).bounding_box();
        assert!(!no_collision(&world, &inside, &entity_ctx()));
        let mut random = world.context_ref().entity_random.clone();
        // East is the only free side.
        super::move_towards_closest_space(&mut world, id, Vec3::new(0.5, 0.375, 0.5));
        let speed = f64::from(random.next_float() * 0.2 + 0.1);
        assert_eq!(
            base_of(&world, id).motion,
            Vec3::new(speed, 0.4 * 0.75, 0.4 * 0.75)
        );
        // The nearer free side wins (north at 0.1 before east at 0.5).
        world.put(BlockPos::new(0, 0, -1), 0);
        let before = base_of(&world, id).motion;
        super::move_towards_closest_space(&mut world, id, Vec3::new(0.5, 0.375, 0.1));
        let speed = random.next_float() * 0.2 + 0.1;
        let expected = Vec3::new(before.x * 0.75, before.y * 0.75, f64::from(-speed));
        assert_eq!(base_of(&world, id).motion, expected);
        // Every side full: up.
        world.put(BlockPos::new(0, 0, -1), st("minecraft:stone"));
        world.put(BlockPos::new(1, 0, 0), st("minecraft:stone"));
        super::move_towards_closest_space(&mut world, id, Vec3::new(0.5, 0.375, 0.5));
        let speed = random.next_float() * 0.2 + 0.1;
        assert_eq!(base_of(&world, id).motion.y, f64::from(speed));
    }

    #[test]
    fn find_free_position() {
        let mut world = MemoryWorld::new();
        put(&mut world, 0, 0, 0, "minecraft:stone");
        put(&mut world, 2, 0, 0, "minecraft:stone");
        let ctx = CollisionContext::empty();
        let allowed = [0.0, 0.4, 0.4, 2.0, 0.6, 0.6];
        let preferred = Vec3::new(0.6, 0.5, 0.5);
        let free = free_position(&world, &ctx, &allowed, preferred, [0.6, 0.6, 0.6]).unwrap();
        assert!(
            (free.x - 1.3).abs() < 1e-12 && free.y == 0.5 && free.z == 0.5,
            "{free:?}"
        );
        // No room for a box wider than the gap.
        let wide = free_position(&world, &ctx, &allowed, preferred, [1.2, 0.6, 0.6]);
        assert_eq!(wide, None);
        // Nothing in the way: the preferred point itself.
        let open = [10.0, 10.0, 10.0, 11.0, 11.0, 11.0];
        let centre = Vec3::new(10.5, 10.5, 10.5);
        let found = free_position(&world, &ctx, &open, centre, [0.6, 0.6, 0.6]);
        assert_eq!(found, Some(centre));
    }

    #[test]
    fn friction_table() {
        assert_eq!(friction(st("minecraft:stone")), 0.6);
        assert_eq!(friction(st("minecraft:ice")), 0.98);
        assert_eq!(friction(st("minecraft:packed_ice")), 0.98);
        assert_eq!(friction(st("minecraft:blue_ice")), 0.989);
        assert_eq!(friction(st("minecraft:slime_block")), 0.8);
        assert_eq!(speed_factor(st("minecraft:soul_sand")), 0.4);
        assert_eq!(speed_factor(st("minecraft:honey_block")), 0.4);
        assert_eq!(speed_factor(st("minecraft:stone")), 1.0);
        assert_eq!(jump_factor(st("minecraft:honey_block")), 0.5);
        // The block that gives the friction: a wall (any offset) or a fence (offsets up to
        // 0.5) is the supporting block itself; otherwise its column at floor(y − offset).
        let mut world = MemoryWorld::new();
        put(&mut world, 0, 0, 0, "minecraft:oak_fence");
        put(&mut world, 1, 0, 0, "minecraft:cobblestone_wall");
        let on_fence = Vec3::new(0.5, 1.5, 0.5);
        let fence = Some(BlockPos::new(0, 0, 0));
        let legacy = on_pos(&world, on_fence, fence, support::LEGACY_OFFSET);
        assert_eq!(legacy, BlockPos::new(0, 0, 0));
        let below = on_pos(&world, on_fence, fence, support::BELOW_OFFSET);
        assert_eq!(
            below,
            BlockPos::new(0, 0, 0),
            "floor(1.5 − 0.500001) is the fence's cell"
        );
        let on_item = on_pos(
            &world,
            Vec3::new(0.5, 1.4, 0.5),
            fence,
            support::ITEM_BELOW_OFFSET,
        );
        assert_eq!(on_item, BlockPos::new(0, 0, 0));
        let wall = Some(BlockPos::new(1, 0, 0));
        let on_wall = on_pos(
            &world,
            Vec3::new(1.5, 1.5, 0.5),
            wall,
            support::LEGACY_OFFSET,
        );
        assert_eq!(on_wall, BlockPos::new(1, 0, 0));
        let stone = Some(BlockPos::new(5, -1, 5));
        let column = on_pos(
            &world,
            Vec3::new(5.9, 0.0, 5.5),
            stone,
            support::ITEM_BELOW_OFFSET,
        );
        assert_eq!(column, BlockPos::new(5, -1, 5));
        let unsupported = on_pos(
            &world,
            Vec3::new(5.9, 0.0, 5.5),
            None,
            support::LEGACY_OFFSET,
        );
        assert_eq!(unsupported, BlockPos::new(5, -1, 5));
    }

    #[test]
    fn gravity_drag_per_type() {
        assert_eq!(gravity_and_drag(MotionKind::Item), (0.04, 0.98));
        assert_eq!(gravity_and_drag(MotionKind::ExperienceOrb), (0.03, 0.98));
        assert_eq!(gravity_and_drag(MotionKind::FallingBlock), (0.04, 0.98));
        assert_eq!(gravity_and_drag(MotionKind::PrimedTnt), (0.04, 0.98));
        let item = MoveFacts::for_kind(MotionKind::Item, false);
        assert_eq!(item.below_offset, support::ITEM_BELOW_OFFSET);
        let orb = MoveFacts::for_kind(MotionKind::ExperienceOrb, false);
        assert_eq!(orb.below_offset, support::ITEM_BELOW_OFFSET);
        let tnt = MoveFacts::for_kind(MotionKind::PrimedTnt, false);
        assert_eq!(tnt.below_offset, support::BELOW_OFFSET);
        assert!(MoveFacts::for_kind(MotionKind::FallingBlock, false).falling_block);
        assert_eq!(MoveFacts::for_kind(MotionKind::Item, true).gravity, 0.0);
        assert_eq!(item.max_up_step, 0.0);
        assert!(!item.living);
    }

    /// One `ItemEntity.tick` movement part (gravity, the `noPhysics` push, the rest rule, the
    /// move, friction and the ground bounce), with slime's `stepOn` slow-down standing in for
    /// the contact pass (CF, W2).
    fn item_tick(world: &mut MemoryWorld, id: i32, state: &mut MoveState, tick: i32) {
        let facts = item_facts();
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.motion.y -= facts.gravity;
        let base = entity.base.clone();
        let b = base.bounding_box();
        let e = 1.0e-7;
        let deflated = [b[0] + e, b[1] + e, b[2] + e, b[3] - e, b[4] - e, b[5] - e];
        let ctx = CollisionContext::of_entity(EntityRef::Stored(id), &base, false);
        let no_physics = !no_collision(world, &deflated, &ctx);
        if no_physics {
            let centre = Vec3::new(base.pos.x, f64::midpoint(b[1], b[4]), base.pos.z);
            super::move_towards_closest_space(world, id, centre);
        }
        let base = base_of(world, id).clone();
        let lateral = base.motion.x * base.motion.x + base.motion.z * base.motion.z;
        let rests = base.on_ground && lateral <= f64::from(1.0e-5_f32) && (tick + id) % 4 != 0;
        if !rests {
            let facts = MoveFacts {
                no_physics,
                ..facts
            };
            move_with(world, id, state, &facts, MoverType::SelfMove, base.motion);
        }
        let base = base_of(world, id).clone();
        state.take_movements(base.old_pos, base.pos);
        if base.on_ground {
            let on = on_pos(world, base.pos, state.support.block, support::LEGACY_OFFSET);
            let d = base.motion.y.abs();
            if world.state(on) == st("minecraft:slime_block") && d < 0.1 {
                let e = 0.4 + d * 0.2;
                let m = &mut world.context().entities.get_mut(id).unwrap().base.motion;
                m.x *= e;
                m.z *= e;
            }
        }
        if !rests {
            let base = base_of(world, id).clone();
            let ground = f64::from(ground_friction(world, &base, state, &facts));
            let drag = f64::from(facts.air_drag);
            let b = &mut world.context().entities.get_mut(id).unwrap().base;
            b.motion = Vec3::new(b.motion.x * ground, b.motion.y * drag, b.motion.z * ground);
            if b.on_ground && b.motion.y < 0.0 {
                b.motion.y *= -0.5;
            }
        }
    }

    /// S7 (a): a strip of `block` at y = −61 over dirt, a stone item on it at x = 2.5 on the
    /// block's top (`top` above −61) with motion 0.3 east, on the ground from the start; the
    /// position and lateral motion after each of 40 ticks. `skip` ids are taken first (the
    /// rest-rule phase).
    fn glide(block: &str, top: f64, skip: i32) -> Vec<(f64, f64)> {
        let mut world = MemoryWorld::new();
        for x in 0..=17 {
            put(&mut world, x, -62, 8, "minecraft:dirt");
            put(&mut world, x, -61, 8, block);
        }
        for _ in 0..skip {
            world.context().entity_ids.next();
        }
        let start = Vec3::new(2.5, -61.0 + top, 8.5);
        let id = spawn(&mut world, start, 0.25, Vec3::new(0.3, 0.0, 0.0));
        let mut state = MoveState::default();
        (1..=40)
            .map(|tick| {
                item_tick(&mut world, id, &mut state, tick);
                let base = base_of(&world, id);
                (base.pos.x, base.motion.x)
            })
            .collect()
    }

    #[test]
    fn item_glide_matches_s7() {
        let ice = glide("minecraft:ice", 1.0, 0);
        assert_eq!(ice[0].1, 0.3 * f64::from(0.98_f32 * 0.98_f32));
        assert!((ice[0].1 - 0.288_120_01).abs() < 1e-8);
        assert_eq!(ice[0].0, 2.8);
        assert_eq!(ice[1].0, 3.088_120_013_475_418);
        assert_eq!(ice[2].0, 3.364_830_487_359_001_6);
        let blue = glide("minecraft:blue_ice", 1.0, 0);
        assert_eq!(blue[0].1, 0.290_766_012_668_609_63);
        for (block, top) in [
            ("minecraft:soul_sand", 0.875),
            ("minecraft:honey_block", 0.9375),
        ] {
            for skip in 0..4 {
                let track = glide(block, top, skip);
                assert_eq!(track[0].1, 0.070_560_008_146_762_96, "{block}");
                // They stop within 8 ticks (a lateral move shorter than √1e-7 with the fall
                // clipped is refused) at the same place whatever the rest-rule phase.
                assert_eq!(track[39].0, 2.891_977_096_073_362, "{block} {skip}");
            }
        }
        let slime = glide("minecraft:slime_block", 1.0, 0);
        assert_eq!(slime[0].1, 0.094_080_004_692_077_64);
        // Slime keeps bouncing (the first landing, no faster than gravity, does not); where it
        // settles depends on the rest-rule phase, and one phase is S7's item exactly.
        let slime = glide("minecraft:slime_block", 1.0, 1);
        assert_eq!(slime[39].0, 2.934_019_610_985_905_6);
    }

    // --- the movement emission (step, swim, flap, hit_ground, bounce) -----------------------

    /// A listener at the origin so every posted event is recorded.
    fn listen(world: &mut MemoryWorld) {
        world.context().game_events.register(ListenerEntry::entity(
            "minecraft:overworld",
            EntityRef::Stored(999),
            Vec3::new(0.5, 0.5, 0.5),
            64,
            DeliveryMode::Unspecified,
        ));
    }

    /// The events the world received, in order.
    fn events(world: &MemoryWorld) -> Vec<GameEvent> {
        world.game_events().iter().map(|post| post.event).collect()
    }

    /// Facts that emit game events, for an orb record moved by hand.
    fn emitting_facts() -> MoveFacts {
        MoveFacts {
            emission: MovementEmissionFacts {
                events: true,
                ..MovementEmissionFacts::NONE
            },
            ..item_facts()
        }
    }

    /// One move of `dx` east with a small fall, so the entity stands on the floor.
    fn walk(
        world: &mut MemoryWorld,
        id: i32,
        state: &mut MoveState,
        facts: &MoveFacts,
        dx: f64,
    ) -> MoveOutcome {
        move_with(
            world,
            id,
            state,
            facts,
            MoverType::SelfMove,
            Vec3::new(dx, -0.01, 0.0),
        )
    }

    #[test]
    fn step_posts_once_per_walked_block() {
        let mut world = MemoryWorld::new();
        listen(&mut world);
        floor(&mut world, -1, (-2, 8), (-2, 2));
        let id = spawn(&mut world, Vec3::new(0.5, 0.0, 0.5), 0.5, Vec3::ZERO);
        let mut state = MoveState::default();
        let facts = emitting_facts();
        // 0.5 × 0.6 = 0.3 of walked distance per move: the fourth passes the first step.
        for n in 1..=4 {
            walk(&mut world, id, &mut state, &facts, 0.5);
            let steps = events(&world)
                .iter()
                .filter(|e| **e == GameEvent::STEP)
                .count();
            assert_eq!(steps, usize::from(n == 4), "after {n} moves");
        }
        assert_eq!(state.next_step, 2.0);
        assert!((state.move_dist - 1.2).abs() < 1e-6);
        let post = world
            .game_events()
            .iter()
            .find(|post| post.event == GameEvent::STEP)
            .copied()
            .unwrap();
        assert_eq!(post.origin, Vec3::new(2.5, 0.0, 0.5));
        assert_eq!(post.context.source, Some(EntityRef::Stored(id)));
        assert_eq!(post.context.affected_state, Some(st("minecraft:stone")));
    }

    #[test]
    fn swim_posts_in_water_when_no_step_was_made() {
        let mut world = MemoryWorld::new();
        listen(&mut world);
        floor(&mut world, -1, (-2, 8), (-2, 2));
        let id = spawn(&mut world, Vec3::new(0.5, 0.0, 0.5), 0.5, Vec3::ZERO);
        let mut state = MoveState {
            in_water: true,
            ..MoveState::default()
        };
        let facts = MoveFacts {
            emission: MovementEmissionFacts {
                events: true,
                is_swimming: true,
                ..MovementEmissionFacts::NONE
            },
            ..item_facts()
        };
        for _ in 0..4 {
            walk(&mut world, id, &mut state, &facts, 0.5);
        }
        assert_eq!(events(&world), [GameEvent::SWIM]);
        assert_eq!(state.next_step, 2.0);
    }

    #[test]
    fn flap_posts_over_air() {
        let mut world = MemoryWorld::new();
        listen(&mut world);
        let id = spawn(&mut world, Vec3::new(0.5, 5.0, 0.5), 0.5, Vec3::ZERO);
        let mut state = MoveState::default();
        let facts = MoveFacts {
            emission: MovementEmissionFacts {
                events: true,
                flap: FlapRule::Airborne,
                ..MovementEmissionFacts::NONE
            },
            ..item_facts()
        };
        let outcome = move_with(
            &mut world,
            id,
            &mut state,
            &facts,
            MoverType::SelfMove,
            Vec3::new(0.5, 0.0, 0.0),
        );
        assert!(outcome.flap);
        assert_eq!(events(&world), [GameEvent::FLAP]);
    }

    /// `Parrot.onFlap` plays `entity.parrot.fly` at 0.15 volume and pitch 1 when its
    /// distance flap fires (a chicken's flap is silent).
    #[test]
    fn a_flapping_parrot_plays_its_fly_sound() {
        let mut world = MemoryWorld::new();
        listen(&mut world);
        let id = world.add_mob("minecraft:parrot", Vec3::new(0.5, 5.0, 0.5));
        let facts = {
            let entity = world.context_ref().entities.get(id).unwrap();
            MoveFacts::of(entity)
        };
        assert_eq!(facts.emission.flap, FlapRule::ByDistance);
        let mut state = MoveState {
            fly_dist: 2.0,
            ..MoveState::default()
        };
        let outcome = move_with(
            &mut world,
            id,
            &mut state,
            &facts,
            MoverType::SelfMove,
            Vec3::new(0.5, 0.0, 0.0),
        );
        assert!(outcome.flap);
        let fly = crate::entity::mob::sounds::sound_id("minecraft:entity.parrot.fly").unwrap();
        let sounds = world.context().events.entities.take();
        assert!(
            sounds.iter().any(|event| matches!(
                event,
                crate::entity::events::EntityEvent::Sound { sound, volume, pitch, .. }
                    if *sound == fly && *volume == 0.15 && *pitch == 1.0
            )),
            "{sounds:?}"
        );
        assert_eq!(events(&world), [GameEvent::FLAP]);
    }

    #[test]
    fn a_silent_or_grounded_parrot_plays_no_fly_sound() {
        // The first case is the control: the others differ from it in one thing each.
        for (silent, floored, heard) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
        ] {
            let mut world = MemoryWorld::new();
            if floored {
                floor(&mut world, 4, (-2, 4), (-2, 2));
            }
            let id = world.add_mob("minecraft:parrot", Vec3::new(0.5, 5.0, 0.5));
            world.context().entities.get_mut(id).unwrap().base.silent = silent;
            let facts = MoveFacts::of(world.context_ref().entities.get(id).unwrap());
            let mut state = MoveState {
                fly_dist: 2.0,
                ..MoveState::default()
            };
            let outcome = move_with(
                &mut world,
                id,
                &mut state,
                &facts,
                MoverType::SelfMove,
                Vec3::new(0.5, -0.01, 0.0),
            );
            assert_eq!(outcome.flap, !floored, "{silent} {floored}");
            let fly = crate::entity::mob::sounds::sound_id("minecraft:entity.parrot.fly").unwrap();
            let sounds = world.context().events.entities.take();
            assert_eq!(
                sounds.iter().any(|event| matches!(
                    event,
                    crate::entity::events::EntityEvent::Sound { sound, .. } if *sound == fly
                )),
                heard,
                "{silent} {floored}: {sounds:?}"
            );
        }
    }

    #[test]
    fn hit_ground_posts_on_a_landing_with_fall() {
        let mut world = MemoryWorld::new();
        listen(&mut world);
        floor(&mut world, -1, (-2, 8), (-2, 2));
        let id = spawn(&mut world, Vec3::new(0.5, 2.0, 0.5), 0.5, Vec3::ZERO);
        let mut state = MoveState::default();
        let facts = emitting_facts();
        let outcome = move_with(
            &mut world,
            id,
            &mut state,
            &facts,
            MoverType::SelfMove,
            Vec3::new(0.0, -2.5, 0.0),
        );
        assert!(outcome.landing.is_some());
        assert_eq!(events(&world), [GameEvent::HIT_GROUND]);
    }

    #[test]
    fn bounce_posts_on_a_bouncy_landing() {
        let mut world = MemoryWorld::new();
        listen(&mut world);
        put(&mut world, 0, -1, 0, "minecraft:slime_block");
        let down = Vec3::new(0.0, -3.5, 0.0);
        let id = spawn(&mut world, Vec3::new(0.5, 3.0, 0.5), 0.5, down);
        let mut state = MoveState::default();
        let facts = MoveFacts {
            living: true,
            ..emitting_facts()
        };
        let outcome = move_with(
            &mut world,
            id,
            &mut state,
            &facts,
            MoverType::SelfMove,
            down,
        );
        assert!(outcome.bounced);
        assert!(events(&world).contains(&GameEvent::BOUNCE));
    }

    /// The landing comes from the move in 26.3 and from the block effects pass in 26.4, with
    /// the same block multipliers.
    #[test]
    fn landing_from_move_or_effects() {
        use plank_data::GameVersion;

        let land = |block: &str, version: GameVersion| {
            plank_data::game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                put(&mut world, 0, -1, 0, block);
                let start = Vec3::new(0.5, 0.5, 0.5);
                let delta = Vec3::new(0.0, -1.0, 0.0);
                let id = spawn(&mut world, start, 0.25, delta);
                let mut state = MoveState::default();
                let outcome = self_move(&mut world, id, &mut state, delta);
                if version == GameVersion::V26_4 {
                    let pos = base_of(&world, id).pos;
                    let movements: Vec<(Vec3, Vec3)> = state
                        .take_movements(start, pos)
                        .iter()
                        .map(|m| (m.from, m.to))
                        .collect();
                    return crate::entity::physics::inside::apply_effects_from_blocks(
                        &mut world,
                        EntityRef::Stored(id),
                        &movements,
                    )
                    .map(|landing| landing.damage);
                }
                outcome.landing.map(|landing| landing.damage)
            })
        };
        for block in [
            "minecraft:slime_block",
            "minecraft:hay_block",
            "minecraft:stone",
        ] {
            assert_eq!(
                land(block, GameVersion::V26_3),
                land(block, GameVersion::V26_4),
                "{block}"
            );
        }
        assert_eq!(
            land("minecraft:slime_block", GameVersion::V26_4)
                .unwrap()
                .multiplier,
            0.0
        );
        assert_eq!(
            land("minecraft:hay_block", GameVersion::V26_4)
                .unwrap()
                .multiplier,
            0.2
        );
    }

    /// The no-op `checkFallDamage` (the parrot, bat, ...): the move still counts into the
    /// fall distance, but no `hit_ground` and no reset, in both versions.
    #[test]
    fn no_op_fall_check_posts_nothing_and_keeps_the_fall() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                listen(&mut world);
                floor(&mut world, -1, (-1, 1), (-1, 1));
                let id = spawn(&mut world, Vec3::new(0.5, 0.5, 0.5), 0.25, Vec3::ZERO);
                let context = FallContext {
                    pos: Vec3::new(0.5, 0.5, 0.5),
                    on_ground: true,
                    effect_pos: BlockPos::new(0, -1, 0),
                    effect_state: st("minecraft:stone"),
                    support: None,
                    emission: emitting_facts().emission,
                    kind: FallKind::None,
                    is_passenger: false,
                };
                let mut fall = 5.0;
                let landing = fall_step(
                    &mut world,
                    EntityRef::Stored(id),
                    &mut fall,
                    -2.0,
                    &context,
                    false,
                    1.0,
                );
                assert_eq!(landing, None);
                // The subtraction still happens; nothing resets or posts.
                assert_eq!(fall, 7.0);
                assert!(events(&world).is_empty(), "{version:?}");
            });
        }
    }
    #[test]
    fn piston_movement_is_limited_per_axis_and_game_tick() {
        let mut state = MoveState::default();
        // A tiny push passes through and does not start a new tick's account.
        let tiny = Vec3::new(1.0e-4, 0.0, 0.0);
        assert_eq!(limit_piston_movement(5, &mut state, tiny), tiny);
        assert_eq!(state.piston_deltas_game_time, 0);
        // Only the first non-zero axis is pushed, and its share adds up within a tick.
        let push = Vec3::new(0.3, 0.4, 0.5);
        let first = limit_piston_movement(5, &mut state, push);
        assert_eq!(first, Vec3::new(0.3, 0.0, 0.0));
        let second = limit_piston_movement(5, &mut state, push);
        assert_eq!(second, Vec3::new(0.51 - 0.3, 0.0, 0.0));
        assert_eq!(limit_piston_movement(5, &mut state, push), Vec3::ZERO);
        let down = limit_piston_movement(5, &mut state, Vec3::new(0.0, -1.0, 0.5));
        assert_eq!(down, Vec3::new(0.0, -0.51, 0.0));
        let south = limit_piston_movement(5, &mut state, Vec3::new(0.0, 0.0, 0.2));
        assert_eq!(south, Vec3::new(0.0, 0.0, 0.2));
        assert_eq!(state.piston_deltas, [0.51, -0.51, 0.2]);
        // The next tick starts from nothing.
        let next = limit_piston_movement(6, &mut state, push);
        assert_eq!(next, Vec3::new(0.3, 0.0, 0.0));
        assert_eq!(state.piston_deltas, [0.3, 0.0, 0.0]);
    }
}
