//! The block contact pass (M10 design D11, D24 block side; EN §1.5, DM §1.3):
//! `Entity.applyEffectsFromBlocks`.
//!
//! 1. An entity that is alive and not `noPhysics`, on the ground, runs `stepOn` of the block at
//!    its legacy on-position (0.2 below; magma and slime here, redstone ore through RS).
//! 2. The movements of the tick (at most 100, the oldest merged: [`super::movement::MoveState`])
//!    are replayed: a movement with its original delta axis by axis in step order (Y first, then
//!    the lateral axis with the larger magnitude), otherwise whole; each part visits the blocks
//!    the box (at the part's end, deflated by 1e-5) crosses
//!    ([`for_each_block_intersected_between`]), at most 16 steps per movement (a spent budget
//!    adds one visit at the movement's end), each block once per pass, air skipped. A block
//!    whose inside shape is the full cube, or whose inside shape the box crosses moving along
//!    the part, gets `entity_inside` (`precise` when the part is shorter than a block); a fluid
//!    whose box the moving box crosses gets the fluid's (water extinguishes; lava clears
//!    freezing, ignites for 15 s and hurts 4.0 after).
//! 3. The [`InsideEffectCollector`] groups the effects by step: when the step changes, the
//!    step's effects flush in [`InsideEffect`] order, each type with its "before" actions, the
//!    effect itself, then its "after" actions; once the pass ends the flushed list runs in
//!    order, stopping when the entity is no longer alive. Hurts a block makes directly (cactus,
//!    campfire, sweet berry bush) run right after its `entity_inside`, before the collector.
//! 4. In 26.4, after the collected effects and before the rain, the fall step for a stored
//!    entity (`isLocalInstanceAuthoritative`: players never run it here): the sum of the
//!    movements' y is subtracted as a double, the fall is multiplied by the last fluid
//!    update's fall multiplier (0 for water touched while moving, else the minimum of the
//!    fluids' multipliers over the positive heights), and a landing runs the block's
//!    `fallOn`, the `hit_ground` event and the reset. 26.3 does this in its move instead.
//! 5. Rain at the feet or the top of the box clears fire; the extinguish sound
//!    (`entity.generic.extinguish_fire`, 0.7, 1.6 ± 0.4 from the entity random) plays when the
//!    entity stopped burning or freezing during the pass (26.4: at most once per 20 ticks and
//!    not for a silent entity; 26.3: through the level even when silent); an entity that is not burning and was
//!    not ignited during the pass gets `−fire_immune_ticks` fire ticks (0, players −20), the
//!    grace a fire block counts up before it ignites again.
//!
//! Contact applies with no move in the tick: the closing movement from the old to the current
//! position (zero long for an entity standing still) visits the blocks the box touches (S7,
//! S12).
//!
//! The entity's fields the pass reads and changes travel as a [`ContactBody`] inside the
//! collector, so the block hooks (which name the entity by [`EntityRef`]) change a stored
//! entity and a player alike; hurts go through a [`ContactHost`]. Stored entities use
//! [`apply_effects_from_movements`] (or [`apply_recorded_effects`], which takes the moves the
//! entity recorded); the player living tick (PL) builds a body from the player's state, runs
//! [`apply_effects_to_body`] with its own host and reads the body back (fire ticks, frozen
//! ticks, powder snow, stuck speed, fall distance, effects to add).

#![allow(
    clippy::float_cmp,
    reason = "vanilla's exact comparisons of movement components"
)]

use std::collections::HashSet;

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, GameMode, Vec3};

use super::collide::floor;
use super::fluid::FluidHeights;
use super::movement::{
    FallContext, FallKind, Landing, MoveFacts, Movement, MovementEmissionFacts, fall_step,
};
use super::support::{self, LEGACY_OFFSET};
use crate::blocks::families::state::{get_int, is_air, name};
use crate::entity::events::EntityEvent;
use crate::entity::players::PlayerPort;
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::fluids::state::fluid_state;
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::world::events::SoundSource;
use crate::world::{BlockWorld, PlayerFacts};

/// The steps one movement may visit (`checkInsideBlocks`' budget).
pub const MAX_STEPS_PER_MOVEMENT: i32 = 16;

/// `getTicksRequiredToFreeze`.
pub const TICKS_REQUIRED_TO_FREEZE: i32 = 140;

/// `Player.getFireImmuneTicks` (every other entity: 0, `Entity.getFireImmuneTicks`).
pub const PLAYER_FIRE_IMMUNE_TICKS: i32 = 20;

/// The sound of an entity that stopped burning or freezing.
pub const EXTINGUISH_SOUND: &str = "minecraft:entity.generic.extinguish_fire";

/// The sound of a successful lava hurt.
pub const BURN_SOUND: &str = "minecraft:entity.generic.burn";

/// `InsideBlockEffectType`, in its flush order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InsideEffect {
    /// Powder snow: freezing builds up.
    Freeze,
    /// Fire and lava: freezing clears.
    ClearFreeze,
    /// Fire and soul fire.
    FireIgnite,
    /// Lava (and lava cauldrons).
    LavaIgnite,
    /// Water, water cauldrons, powder snow.
    Extinguish,
}

impl InsideEffect {
    /// Every type, in flush order.
    pub const ALL: [InsideEffect; 5] = [
        Self::Freeze,
        Self::ClearFreeze,
        Self::FireIgnite,
        Self::LavaIgnite,
        Self::Extinguish,
    ];
}

/// Something the pass runs for a block: a collector effect, a "before" or "after" action of
/// one, or a hurt the block makes directly.
#[derive(Debug, Clone, PartialEq)]
pub enum ContactAction {
    /// The effect itself (`InsideBlockEffectType.effect`).
    Effect(InsideEffect),
    /// `hurtServer(damageSources().source(kind), amount)`.
    Hurt {
        /// The `minecraft:damage_type` key.
        kind: &'static str,
        /// The amount.
        amount: f32,
    },
    /// `Entity.lavaHurt`: 4.0 `lava` unless fire immune, the burn sound on success.
    LavaHurt,
    /// `addEffect` on a living entity unless it is invulnerable to the damage type.
    EffectUnlessInvulnerable {
        /// The `minecraft:mob_effect` key.
        effect: &'static str,
        /// The duration in ticks.
        duration: i32,
        /// The `minecraft:damage_type` key.
        damage: &'static str,
    },
    /// A burning entity lowers the layered cauldron at the position by one level (a powder
    /// snow cauldron becomes a water cauldron first).
    LowerCauldron(BlockPos),
    /// A burning entity melts the powder snow at the position (with `mob_griefing`, or a
    /// player).
    MeltPowderSnow(BlockPos),
}

/// The fields of an entity the contact pass and the fluid pass read and change (a stored
/// entity's [`crate::entity::EntityBase`], or the player's state as PL holds it).
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent entity flags"
)]
pub struct ContactBody {
    /// Who.
    pub entity: EntityRef,
    /// The `minecraft:entity_type` id (players: the player type).
    pub type_id: i32,
    /// The position (bottom centre of the box).
    pub pos: Vec3,
    /// The position at the start of the tick.
    pub old_pos: Vec3,
    /// Box width.
    pub width: f32,
    /// Box height.
    pub height: f32,
    /// Eye height above the feet.
    pub eye_height: f32,
    /// `deltaMovement`.
    pub motion: Vec3,
    /// `onGround`.
    pub on_ground: bool,
    /// The supporting block (for the legacy on-position).
    pub support: Option<BlockPos>,
    /// `fallDistance`.
    pub fall_distance: f64,
    /// A water fluid touched while moving (`EntityFluidInteraction` mark, 26.4). The fluid
    /// pass clears it; the inside pass sets it.
    pub touched_water: bool,
    /// The heights of the last fluid update (26.4's fall multiplier reads them).
    pub fluid_heights: FluidHeights,
    /// The landing with a fall of this pass's fall step (26.4; the caller applies the
    /// damage).
    pub landing: Option<Landing>,
    /// `remainingFireTicks`.
    pub remaining_fire_ticks: i32,
    /// A player with the invulnerable ability: at most 1 fire tick is stored
    /// ([`ContactBody::set_fire_ticks`]).
    pub fire_capped: bool,
    /// `TicksFrozen`.
    pub ticks_frozen: i32,
    /// `isInPowderSnow`, set by the freeze effect for any touched block (the stored entity's
    /// flag is written back; the living tick reads and clears a player's).
    pub in_powder_snow: bool,
    /// `stuckSpeedMultiplier` (cobweb, powder snow, sweet berry bush).
    pub stuck_speed_multiplier: Vec3,
    /// `wasTouchingWater` (the fluid pass keeps it).
    pub in_water: bool,
    /// Alive and in the level.
    pub alive: bool,
    /// `noPhysics` this tick (not affected by blocks).
    pub no_physics: bool,
    /// The `checkFallDamage` variant (the boat has its own).
    pub fall_kind: FallKind,
    /// `isPassenger` (the boat's fall rule).
    pub is_passenger: bool,
    /// A sleeping living entity (`LivingEntity.isSleeping`): it may not use a portal.
    pub sleeping: bool,
    /// A creaking bound to its heart (`Creaking.isHeartBound`): it may not use a portal.
    pub heart_bound: bool,
    /// `isClientAuthoritative`: a player controls it, so `isLocalInstanceAuthoritative` is
    /// false and the fall step does not run in the pass (the move-vehicle packet does it).
    pub client_authoritative: bool,
    /// A living entity.
    pub living: bool,
    /// `fireImmune`.
    pub fire_immune: bool,
    /// `canFreeze` (players: not wearing `#freeze_immune_wearables`, not a spectator).
    pub can_freeze: bool,
    /// `isSteppingCarefully` / `isSuppressingBounce`: sneaking.
    pub sneaking: bool,
    /// The spawn protection as it applies to a player (`mayInteract`); `None` for a stored
    /// entity or an unprotected player.
    pub spawn_protection: Option<crate::interaction::rules::SpawnProtection>,
    /// Has the weaving effect (cobwebs hold less).
    pub weaving: bool,
    /// `isPushedByFluid` (players: not flying).
    pub pushed_by_fluid: bool,
    /// The `minecraft:burning_time` attribute (1 for non-living entities).
    pub burning_time: f64,
    /// `getKnownMovement` of a client-controlled player (`None`: `old_pos − pos`).
    pub known_movement: Option<Vec3>,
    /// `Silent`.
    pub silent: bool,
    /// `extinguishSoundCooldown` (26.4).
    pub extinguish_sound_cooldown: i32,
    /// `tickCount`.
    pub tick_count: i32,
    /// Effects the blocks gave (wither rose): `(minecraft:mob_effect key, duration)`, for the
    /// living rules to add.
    pub added_effects: Vec<(&'static str, i32)>,
    /// The portal blocks whose `entityInside` called `setAsInsidePortal`, in call order (M12
    /// Q2): the stored entity's portal state takes them in [`write_back`], a player's in the
    /// living tick.
    pub portals: Vec<(crate::fire::portal::process::PortalKind, BlockPos)>,
}

impl Default for ContactBody {
    fn default() -> Self {
        Self {
            entity: EntityRef::Stored(0),
            type_id: 0,
            pos: Vec3::ZERO,
            old_pos: Vec3::ZERO,
            width: 0.0,
            height: 0.0,
            eye_height: 0.0,
            motion: Vec3::ZERO,
            on_ground: false,
            support: None,
            fall_distance: 0.0,
            touched_water: false,
            fluid_heights: FluidHeights::default(),
            landing: None,
            remaining_fire_ticks: 0,
            fire_capped: false,
            ticks_frozen: 0,
            in_powder_snow: false,
            stuck_speed_multiplier: Vec3::ZERO,
            in_water: false,
            alive: true,
            no_physics: false,
            fall_kind: FallKind::Entity,
            is_passenger: false,
            sleeping: false,
            heart_bound: false,
            client_authoritative: false,
            living: false,
            fire_immune: false,
            can_freeze: true,
            sneaking: false,
            spawn_protection: None,
            weaving: false,
            pushed_by_fluid: true,
            burning_time: 1.0,
            known_movement: None,
            silent: false,
            extinguish_sound_cooldown: 0,
            tick_count: 0,
            added_effects: Vec::new(),
            portals: Vec::new(),
        }
    }
}

impl ContactBody {
    /// The body of the stored entity `id` (`None` when there is no such record).
    pub fn of_stored(world: &dyn BlockWorld, id: i32) -> Option<Self> {
        let entity = world.context_ref().entities.get(id)?;
        let base = &entity.base;
        let facts = u16::try_from(base.type_id)
            .ok()
            .and_then(plank_data::entities::entity_type);
        // `isClientAuthoritative`: `getControllingPassenger` is a player.
        let client_authoritative =
            crate::entity::riding::controlling_player_of_level(world, id).is_some();
        Some(Self {
            entity: EntityRef::Stored(id),
            type_id: base.type_id,
            pos: base.pos,
            old_pos: base.old_pos,
            width: base.width,
            height: base.height,
            eye_height: crate::entity::mob::eye_height_of(entity),
            motion: base.motion,
            on_ground: base.on_ground,
            support: base.physics.support.block,
            fall_distance: base.fall_distance,
            touched_water: base.physics.touched_water,
            fluid_heights: base.physics.fluid_heights,
            remaining_fire_ticks: base.remaining_fire_ticks,
            ticks_frozen: base.ticks_frozen,
            in_powder_snow: base.in_powder_snow,
            stuck_speed_multiplier: base.physics.stuck_speed_multiplier,
            in_water: base.physics.in_water,
            alive: crate::entity::portal_alive(entity),
            living: facts.is_some_and(plank_data::entities::EntityType::is_living),
            fall_kind: super::movement::fall_kind_of_entity(entity),
            is_passenger: base.vehicle.is_some(),
            // `isSleeping` of a mob; `isHeartBound` of a creaking.
            sleeping: matches!(&entity.kind, EntityKind::Mob(mob) if mob.mob.sleeping_pos.is_some()),
            heart_bound: matches!(&entity.kind, EntityKind::Mob(mob) if crate::entity::mob::kinds::creaking::is_heart_bound(mob)),
            client_authoritative,
            known_movement: client_authoritative
                .then(|| crate::entity::riding::known_movement(world, id)),
            // `ItemEntity.fireImmune`: the stack's `damage_resistant` counts too (netherite
            // in lava is never set on fire).
            fire_immune: match &entity.kind {
                EntityKind::Item(item) => crate::entity::item::fire_immune(base, item),
                // M11c2 CK: a heart-bound creaking is fire immune.
                EntityKind::Mob(mob) => {
                    facts.is_some_and(|t| t.fire_immune)
                        || crate::entity::mob::kinds::creaking::is_heart_bound(mob)
                }
                _ => facts.is_some_and(|t| t.fire_immune),
            },
            // `canFreeze` of a mob (M11a): its type, its worn items and the skeleton.
            can_freeze: match &entity.kind {
                EntityKind::Mob(mob) => crate::entity::mob::tick::can_freeze(
                    base.type_id,
                    mob,
                    base.remaining_fire_ticks > 0 && !facts.is_some_and(|facts| facts.fire_immune),
                ),
                _ => true,
            },
            silent: base.silent,
            extinguish_sound_cooldown: base.extinguish_sound_cooldown,
            tick_count: base.tick_count,
            // `isPushedByFluid`: water creatures (the fish, the squids) are not (M11b), nor
            // is the nautilus family (M11d NT).
            pushed_by_fluid: match &entity.kind {
                EntityKind::Mob(mob) => {
                    mob.species.is_pushed_by_fluid() && !mob.species.is_water_creature()
                }
                _ => true,
            },
            ..Self::default()
        })
    }

    /// The body of a player from its facts: position, box, eyes, ground and sneaking; the
    /// fire, frozen and fall state at their defaults (−20 fire ticks). PL overwrites the
    /// fields it keeps.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "box and eye sizes are small"
    )]
    pub fn of_player(facts: &PlayerFacts) -> Self {
        let b = facts.bounding_box;
        let width = (b[3] - b[0]) as f32;
        let height = (b[4] - b[1]) as f32;
        let eye_height = (facts.eyes.y - facts.feet.y) as f32;
        Self {
            entity: EntityRef::Player(facts.entity_id),
            type_id: plank_data::entities::entity_type_id("minecraft:player").map_or(0, i32::from),
            pos: facts.feet,
            old_pos: facts.feet,
            width,
            height,
            eye_height,
            on_ground: facts.on_ground,
            remaining_fire_ticks: -PLAYER_FIRE_IMMUNE_TICKS,
            fire_capped: matches!(facts.game_mode, GameMode::Creative | GameMode::Spectator),
            alive: facts.alive,
            no_physics: facts.spectator,
            living: true,
            is_passenger: facts.vehicle.is_some(),
            can_freeze: !facts.spectator,
            sneaking: facts.sneaking,
            spawn_protection: facts.spawn_protection,
            pushed_by_fluid: !facts.creative_flying,
            silent: facts.silent,
            ..Self::default()
        }
    }

    /// `makeBoundingBox(pos)`.
    pub fn box_at(&self, pos: Vec3) -> Aabb {
        let half = f64::from(self.width) / 2.0;
        [
            pos.x - half,
            pos.y,
            pos.z - half,
            pos.x + half,
            pos.y + f64::from(self.height),
            pos.z + half,
        ]
    }

    /// The box at the current position.
    pub fn bounding_box(&self) -> Aabb {
        self.box_at(self.pos)
    }

    /// `isOnFire` on the server: burning and not fire immune.
    pub fn is_on_fire(&self) -> bool {
        !self.fire_immune && self.remaining_fire_ticks > 0
    }

    /// `getFireImmuneTicks`: 20 for players, 0 for every other entity.
    pub fn fire_immune_ticks(&self) -> i32 {
        if self.entity.is_player() {
            PLAYER_FIRE_IMMUNE_TICKS
        } else {
            0
        }
    }

    /// `makeStuckInBlock`: the fall distance resets and the next move is scaled.
    pub fn make_stuck(&mut self, multiplier: Vec3) {
        self.fall_distance = 0.0;
        self.stuck_speed_multiplier = multiplier;
    }

    /// `igniteForTicks`: the fire ticks rise to `ticks` (× `burning_time` for living
    /// entities), never fall.
    #[allow(clippy::cast_possible_truncation, reason = "Java's (int) floor")]
    pub fn ignite_for_ticks(&mut self, ticks: i32) {
        let ticks = if self.living {
            (f64::from(ticks) * self.burning_time).floor() as i32
        } else {
            ticks
        };
        if self.remaining_fire_ticks < ticks {
            self.set_fire_ticks(ticks);
        }
    }

    /// `setRemainingFireTicks`: an invulnerable player keeps at most 1.
    pub fn set_fire_ticks(&mut self, ticks: i32) {
        self.remaining_fire_ticks = if self.fire_capped {
            ticks.min(1)
        } else {
            ticks
        };
    }

    /// `igniteForSeconds`: `floor(seconds × 20)` ticks.
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
    pub fn ignite_for_seconds(&mut self, seconds: f32) {
        self.ignite_for_ticks((seconds * 20.0).floor() as i32);
    }

    /// `clearFire`: burning stops; a negative grace is kept.
    pub fn clear_fire(&mut self) {
        self.remaining_fire_ticks = self.remaining_fire_ticks.min(0);
    }

    /// `getKnownMovement` for a client-controlled player, `old_pos − pos` otherwise.
    pub fn known_movement(&self) -> Vec3 {
        self.known_movement
            .unwrap_or_else(|| sub(self.old_pos, self.pos))
    }

    /// The category the entity's sounds play in (`getSoundSource`): players, ambient for items
    /// (S5, S7), neutral otherwise.
    pub fn sound_source(&self) -> SoundSource {
        if self.entity.is_player() {
            SoundSource::Players
        } else if is_type(self.type_id, "minecraft:item") {
            SoundSource::Ambient
        } else {
            SoundSource::Neutral
        }
    }
}

/// `InsideBlockEffectApplier.StepBasedCollector`, with the entity's [`ContactBody`]: the
/// effects and actions of one movement step, flushed in [`InsideEffect`] order when the step
/// changes.
#[derive(Debug, Clone)]
pub struct InsideEffectCollector {
    body: ContactBody,
    effects: Vec<InsideEffect>,
    before: Vec<(InsideEffect, ContactAction)>,
    after: Vec<(InsideEffect, ContactAction)>,
    direct: Vec<ContactAction>,
    flushed: Vec<ContactAction>,
    last_step: i32,
}

impl Default for InsideEffectCollector {
    fn default() -> Self {
        Self::with_body(ContactBody::default())
    }
}

impl InsideEffectCollector {
    /// An empty collector (with a default body).
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty collector for `body`.
    pub fn with_body(body: ContactBody) -> Self {
        Self {
            body,
            effects: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            direct: Vec::new(),
            flushed: Vec::new(),
            last_step: -1,
        }
    }

    /// The entity the pass is for.
    pub fn body(&self) -> &ContactBody {
        &self.body
    }

    /// The entity the pass is for, mutable (stuck speed, motion, effects).
    pub fn body_mut(&mut self) -> &mut ContactBody {
        &mut self.body
    }

    /// The body, ending the collector.
    pub fn into_body(self) -> ContactBody {
        self.body
    }

    /// `apply(type)`: records an effect for this step (each type once).
    pub fn apply(&mut self, effect: InsideEffect) {
        if !self.effects.contains(&effect) {
            self.effects.push(effect);
        }
    }

    /// `runBefore(type, action)`: runs `action` just before `effect` in this step's flush.
    pub fn run_before(&mut self, effect: InsideEffect, action: ContactAction) {
        self.before.push((effect, action));
    }

    /// `runAfter(type, action)`: runs `action` just after `effect` in this step's flush.
    pub fn run_after(&mut self, effect: InsideEffect, action: ContactAction) {
        self.after.push((effect, action));
    }

    /// A hurt the block makes at once (`hurtServer` inside `entityInside`): it runs as soon
    /// as the block's hook returns, before any flushed effect.
    pub fn hurt(&mut self, kind: &'static str, amount: f32) {
        self.direct.push(ContactAction::Hurt { kind, amount });
    }

    /// An effect the block gives at once unless the entity is invulnerable to `damage`.
    pub fn effect_unless_invulnerable(
        &mut self,
        effect: &'static str,
        duration: i32,
        damage: &'static str,
    ) {
        self.direct.push(ContactAction::EffectUnlessInvulnerable {
            effect,
            duration,
            damage,
        });
    }

    /// The effects recorded in this step, in flush order, clearing them.
    pub fn take(&mut self) -> Vec<InsideEffect> {
        let mut effects = std::mem::take(&mut self.effects);
        effects.sort_unstable();
        effects
    }

    /// `advanceStep(step)`: a new step flushes the previous one.
    pub fn advance_step(&mut self, step: i32) {
        if self.last_step != step {
            self.last_step = step;
            self.flush_step();
        }
    }

    /// `flushStep`: per type in order, its "before" actions, the effect, its "after" actions
    /// join the list the pass runs.
    pub fn flush_step(&mut self) {
        for effect in InsideEffect::ALL {
            for (_, action) in self.before.iter().filter(|(e, _)| *e == effect) {
                self.flushed.push(action.clone());
            }
            if self.effects.contains(&effect) {
                self.flushed.push(ContactAction::Effect(effect));
            }
            for (_, action) in self.after.iter().filter(|(e, _)| *e == effect) {
                self.flushed.push(action.clone());
            }
        }
        self.effects.clear();
        self.before.clear();
        self.after.clear();
    }

    /// The flushed list, in run order (what `applyAndClear` runs), clearing it.
    pub fn take_flushed(&mut self) -> Vec<ContactAction> {
        std::mem::take(&mut self.flushed)
    }

    /// The direct hurts queued by the last hook, clearing them.
    fn take_direct(&mut self) -> Vec<ContactAction> {
        std::mem::take(&mut self.direct)
    }
}

/// What the pass needs besides the body: the world, and `hurtServer` for the entity.
pub trait ContactHost {
    /// The level.
    fn world(&mut self) -> &mut dyn BlockWorld;
    /// `hurtServer(source, amount)` on the body's entity: whether the hurt went through.
    fn hurt(&mut self, body: &mut ContactBody, source: &DamageSource, amount: f32) -> bool;
    /// `isInvulnerableTo(source)` of the body's entity.
    fn is_invulnerable_to(&mut self, body: &ContactBody, source: &DamageSource) -> bool;
}

/// The host over the world alone: stored entities take damage by their kind
/// ([`hurt_stored`]); a player's hurt goes to the entity outbox
/// ([`EntityEvent::PlayerHurt`], applied by the application through LS's pipeline) and counts
/// as a success.
pub struct WorldHost<'a>(pub &'a mut dyn BlockWorld);

impl ContactHost for WorldHost<'_> {
    fn world(&mut self) -> &mut dyn BlockWorld {
        &mut *self.0
    }

    fn hurt(&mut self, body: &mut ContactBody, source: &DamageSource, amount: f32) -> bool {
        match body.entity {
            EntityRef::Stored(id) => {
                let hurt = hurt_stored(&mut *self.0, id, source, amount);
                if !stored_alive(&*self.0, id) {
                    body.alive = false;
                }
                hurt
            }
            EntityRef::Player(target) => {
                self.0
                    .context()
                    .events
                    .entities
                    .push(EntityEvent::PlayerHurt {
                        target,
                        source: source.clone(),
                        amount,
                    });
                true
            }
        }
    }

    fn is_invulnerable_to(&mut self, body: &ContactBody, source: &DamageSource) -> bool {
        match body.entity {
            EntityRef::Stored(id) => {
                crate::entity::mob::living::is_invulnerable_to(&mut *self.0, id, source)
            }
            // A player's own pass runs on its tick host.
            EntityRef::Player(_) => false,
        }
    }
}

/// Damage types in `#minecraft:is_fire` that blocks deal.
const FIRE_DAMAGE: [&str; 5] = [
    "minecraft:in_fire",
    "minecraft:on_fire",
    "minecraft:lava",
    "minecraft:hot_floor",
    "minecraft:campfire",
];

/// `hurtServer` of a non-living stored entity: items and orbs lose `amount` health
/// (truncated), are marked hurt and are discarded at 0; removed, invulnerable (outside
/// `out_of_world` and `generic_kill`) and fire-immune (fire sources) entities refuse; falling
/// blocks, TNT and static entities never take damage. A boat or minecart takes the vehicle
/// damage rules (M11d SK-V).
///
/// IT (D13) owns the item's full rules (`damage_resistant`, mob sources without
/// `mob_griefing`, spilling containers); this is the part the contact pass needs. A mob takes
/// the living pipeline instead (`crate::entity::mob::living::hurt_stored`; M11a): the answer
/// is whether the hurt went through.
pub fn hurt_stored(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> bool {
    // `EnderDragonPart.hurtServer`: a child hitbox is no record; its hit is the parent's.
    if world.context_ref().entities.is_part(id) {
        let takes = crate::entity::mob::living::part_takes(world.as_dyn(), id, source, amount);
        return crate::entity::mob::living::hurt_stored(world, id, source, amount).hurt || takes;
    }
    // M11d SK-V: a boat or minecart takes the vehicle damage rules (the explosion, contact
    // and fire call sites all arrive here).
    if matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Vehicle(_))
    ) {
        // `source.getEntity()` is a player with `instabuild`: a creative player's arrow too.
        let creative =
            crate::entity::static_entity::is_creative_player(world.as_dyn(), source.causing);
        return crate::entity::vehicle::tick::hurt(world, id, source, amount, creative);
    }
    // Items have their own damage rules (IT: damage_resistant tags, spilling containers).
    if matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Item(_))
    ) {
        return crate::entity::item::hurt(world, id, source, amount);
    }
    // M11c1 GS: any hurt destroys a shulker bullet (`ShulkerBullet.hurtServer`).
    if crate::entity::projectile::shulker_bullet::is_bullet(world.as_dyn(), id) {
        return crate::entity::projectile::shulker_bullet::hurt_server(world, id);
    }
    // Displays, interactions and markers refuse every hurt.
    if matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Display(_) | EntityKind::Interaction(_) | EntityKind::Marker)
    ) {
        return false;
    }
    // v1.0: frames, paintings and armor stands.
    if matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Static(_))
    ) {
        return crate::entity::static_entity::hurt(world, id, source);
    }
    // M11a: mobs take the living damage pipeline (MB, design §3.2).
    if matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Mob(_))
    ) {
        return crate::entity::mob::living::hurt_stored(world, id, source, amount).hurt;
    }
    let creative = crate::entity::static_entity::is_creative_player(world.as_dyn(), source.causing);
    let Some(entity) = world.context().entities.get_mut(id) else {
        return false;
    };
    let fire_immune = u16::try_from(entity.base.type_id)
        .ok()
        .and_then(plank_data::entities::entity_type)
        .is_some_and(|t| t.fire_immune);
    let bypasses = matches!(
        source.kind.as_str(),
        "minecraft:out_of_world" | "minecraft:generic_kill"
    );
    if !entity.base.is_alive()
        || ((entity.base.invulnerable || entity.base.invulnerable_time > 0)
            && !bypasses
            && !creative)
        || (fire_immune && FIRE_DAMAGE.contains(&source.kind.as_str()))
    {
        return false;
    }
    let health = match &mut entity.kind {
        EntityKind::Item(item) => &mut item.health,
        EntityKind::ExperienceOrb(orb) => &mut orb.health,
        _ => return false,
    };
    #[allow(clippy::cast_possible_truncation, reason = "Java's (int) cast")]
    let left = (f32::from(*health) - amount) as i32;
    *health = i16::try_from(left).unwrap_or(i16::MIN);
    entity.base.sync_velocity = true;
    if left <= 0 {
        remove_entity(world, id, RemovalReason::Discarded);
    }
    true
}

/// [`hurt_stored`] with the causing player's main-hand stack (through the port) in
/// the killer-weapon scratch for the duration: a death in this hurt reads it as the
/// killer's weapon (Looting, `smelts_loot`), whatever the direct entity — a player's
/// projectile counts the sword in his main hand, not the bow he fired with, exactly
/// as the official loot context reads the attacking entity's equipment. The scratch
/// the application set around its own hurt is restored afterwards. Projectile paths
/// that hold the port hurt through here.
pub fn hurt_stored_with_players(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> bool {
    let previous = world.context().mob_tick.killer_weapon.take();
    if let Some(EntityRef::Player(player)) = source.causing
        && let Some(stack) = players.equipment(player).first().cloned()
        && !stack.is_empty()
    {
        world.context().mob_tick.killer_weapon = Some((player, stack));
    }
    let hurt = hurt_stored(world, id, source, amount);
    world.context().mob_tick.killer_weapon = previous;
    hurt
}

/// Whether the stored entity `id` is still in the level.
fn stored_alive(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|e| e.base.is_alive())
}

/// `applyEffectsFromBlocks` for `entity` over explicit `from`, `to` pairs (each replayed
/// whole, with no original delta). Stored entities are changed in the store; a player is read
/// from [`BlockWorld::players`] and its hurts go to the entity outbox (its fire and frozen
/// state is PL's: see [`apply_effects_to_body`]). Returns the stored entity's landing with a
/// fall of the 26.4 fall step.
pub fn apply_effects_from_blocks(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
    movements: &[(Vec3, Vec3)],
) -> Option<Landing> {
    let movements: Vec<Movement> = movements
        .iter()
        .map(|&(from, to)| Movement {
            from,
            to,
            delta: None,
        })
        .collect();
    apply_effects_from_movements(world, entity, &movements, true)
}

/// `applyEffectsFromBlocks` for `entity` over `movements` (with their original deltas, for
/// the per-axis replay); see [`apply_effects_from_blocks`]. `accumulate_fall` is the
/// official's flag (false for the boat's second call); it only matters in 26.4.
pub fn apply_effects_from_movements(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
    movements: &[Movement],
    accumulate_fall: bool,
) -> Option<Landing> {
    match entity {
        EntityRef::Stored(id) => {
            let mut body = ContactBody::of_stored(world, id)?;
            let before = body.clone();
            apply_effects_to_body(&mut WorldHost(world), &mut body, movements, accumulate_fall);
            let landing = body.landing.take();
            write_back(world, &before, &body);
            landing
        }
        EntityRef::Player(id) => {
            let facts = world
                .players()
                .iter()
                .find(|p| p.entity_id == id)
                .copied()?;
            let mut body = ContactBody::of_player(&facts);
            apply_effects_to_body(&mut WorldHost(world), &mut body, movements, accumulate_fall);
            None
        }
    }
}

/// `applyEffectsFromBlocks` for the stored entity `id` over the moves it recorded this tick
/// ([`super::movement::MoveState::take_movements`]: the record is cleared; with no move, one
/// from the old to the current position). Returns the landing with a fall (26.4).
pub fn apply_recorded_effects(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let base = world.context().entities.get_mut(id).map(|e| &mut e.base)?;
    let (old, pos) = (base.old_pos, base.pos);
    let movements = base.physics.take_movements(old, pos);
    apply_effects_from_movements(world, EntityRef::Stored(id), &movements, true)
}

/// `Entity.updateFallDistanceAndCheckFallDamage` for the stored entity `id` over `delta_y`
/// (the minecart's own call after its move, `AbstractMinecart.move`): the fall step with the
/// entity's effect position and state. Returns the landing with a fall.
pub fn update_fall_distance(world: &mut dyn BlockWorld, id: i32, delta_y: f64) -> Option<Landing> {
    let mut body = ContactBody::of_stored(world, id)?;
    let before = body.clone();
    let effect_pos = support::on_pos(world.as_dyn(), body.pos, body.support, LEGACY_OFFSET);
    let effect_state = world.state(effect_pos);
    let multiplier = fall_multiplier(body.touched_water, body.fluid_heights);
    let context = FallContext {
        pos: body.pos,
        on_ground: body.on_ground,
        effect_pos,
        effect_state,
        support: body.support,
        emission: fall_emission(world, body.entity),
        kind: body.fall_kind,
        is_passenger: body.is_passenger,
    };
    let landing = fall_step(
        world,
        body.entity,
        &mut body.fall_distance,
        delta_y,
        &context,
        body.in_water,
        multiplier,
    );
    write_back(world, &before, &body);
    landing
}

/// `Entity.doCheckFallDamage` (26.3) / `updateFallDistanceAndCheckFallDamageForClientControlledEntity`
/// (26.4) of the stored `id` after the client moved it by `movement` to `on_ground`: the
/// move-vehicle packet's fall step. The ground flag goes on the record
/// (`setOnGroundWithMovement`), then nothing at all when the box touches an unloaded chunk;
/// otherwise the supporting block is re-checked from `on_ground` and `movement`, and the fall
/// step runs at the legacy on-position below (26.4's fluid multiplier, 26.3's in-water rule).
pub fn client_vehicle_fall(
    world: &mut dyn BlockWorld,
    id: i32,
    movement: Vec3,
    on_ground: bool,
) -> Option<Landing> {
    let (aabb, falling_block) = {
        let entity = world.context_ref().entities.get(id)?;
        (
            entity.base.bounding_box(),
            matches!(entity.kind, EntityKind::FallingBlock(_)),
        )
    };
    if let Some(base) = world.context().entities.get_mut(id).map(|e| &mut e.base) {
        base.on_ground = on_ground;
    }
    // `setOnGroundWithMovement(onGround, movement)`.
    check_body_support(world, id, &aabb, movement, on_ground, falling_block);
    if super::fluid::touching_unloaded_chunk(world.as_dyn(), &aabb) {
        return None;
    }
    // `doCheckFallDamage` checks the supporting block again.
    check_body_support(world, id, &aabb, movement, on_ground, falling_block);
    update_fall_distance(world, id, movement.y)
}

/// `Entity.checkSupportingBlock(onGround, movement)` of the stored `id` with box `aabb`.
fn check_body_support(
    world: &mut dyn BlockWorld,
    id: i32,
    aabb: &Aabb,
    movement: Vec3,
    on_ground: bool,
    falling_block: bool,
) {
    let (pos, mut support, context) = {
        let Some(entity) = world.context_ref().entities.get(id) else {
            return;
        };
        (
            entity.base.pos,
            entity.base.physics.support,
            super::shapes::CollisionContext::of_entity(
                EntityRef::Stored(id),
                &entity.base,
                falling_block,
            ),
        )
    };
    support::check_supporting_block(
        world.as_dyn(),
        &context,
        &mut support,
        aabb,
        pos,
        on_ground,
        Some(movement),
    );
    if let Some(base) = world.context().entities.get_mut(id).map(|e| &mut e.base) {
        base.physics.support = support;
    }
}

/// Writes the fields a pass may change back into the stored entity (`before`: the body as
/// read, so the frozen ticks' synched data is set only when they changed).
pub fn write_back(world: &mut dyn BlockWorld, before: &ContactBody, body: &ContactBody) {
    use crate::fire::portal::process::dimension_changing_delay;
    let EntityRef::Stored(id) = body.entity else {
        return;
    };
    // The delay a portal restarts the cooldown with (`setAsInsidePortal`), riders and all.
    let portal_delay = world
        .context_ref()
        .entities
        .get(id)
        .filter(|_| !body.portals.is_empty())
        .map(|entity| dimension_changing_delay(world.as_dyn(), entity));
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let base = &mut entity.base;
    if !base.is_alive() {
        return;
    }
    base.motion = body.motion;
    base.fall_distance = body.fall_distance;
    base.in_powder_snow = body.in_powder_snow;
    base.physics.touched_water = body.touched_water;
    base.physics.fluid_heights = body.fluid_heights;
    base.remaining_fire_ticks = body.remaining_fire_ticks;
    base.physics.stuck_speed_multiplier = body.stuck_speed_multiplier;
    base.physics.in_water = body.in_water;
    base.extinguish_sound_cooldown = body.extinguish_sound_cooldown;
    if let Some(delay) = portal_delay {
        use crate::fire::portal::process::set_as_inside_portal;
        for &(kind, pos) in &body.portals {
            set_as_inside_portal(
                &mut base.portal_cooldown,
                &mut base.portal,
                kind,
                pos,
                delay,
            );
        }
    }
    if body.ticks_frozen != before.ticks_frozen {
        base.ticks_frozen = body.ticks_frozen;
        if let Some(index) = crate::entity::data::index(base.type_id, "DATA_TICKS_FROZEN") {
            base.data.set(
                index,
                crate::entity::data::DataValue::Int(body.ticks_frozen),
            );
        }
    }
    // The effects the blocks gave (wither rose, open eyeblossom): `addEffect` on a mob, with
    // its immunities.
    for &(name, duration) in &body.added_effects {
        if let Some(effect) = plank_data::effects::mob_effect_id(name) {
            crate::entity::mob::living::give_effect(
                world,
                id,
                crate::living::effects::MobEffectInstance::new(u32::from(effect), duration, 0),
            );
        }
    }
}

/// `applyEffectsFromBlocks` on `body` (see the module documentation), with `host` for the
/// world and the hurts. The caller reads the body back. `accumulate_fall` is the official's
/// flag for the 26.4 fall step (false for the boat's second call); players and
/// player-controlled entities never run it (`isLocalInstanceAuthoritative` is false for
/// them: their fall is checked with their move packets).
pub fn apply_effects_to_body(
    host: &mut dyn ContactHost,
    body: &mut ContactBody,
    movements: &[Movement],
    accumulate_fall: bool,
) {
    if !body.alive || body.no_physics {
        return;
    }
    // 26.4 reads the effect position and state at the start, before `stepOn` and the inside
    // pass (the fall step uses them at the end).
    let effect_pos = support::on_pos(host.world(), body.pos, body.support, LEGACY_OFFSET);
    let effect_state = host.world().state(effect_pos);
    if body.on_ground {
        step_on(host, body);
    }
    if !body.alive {
        return;
    }
    let was_on_fire = body.is_on_fire();
    let was_freezing = body.ticks_frozen > 0;
    let fire_before = body.remaining_fire_ticks;
    let mut collector = InsideEffectCollector::with_body(std::mem::take(body));
    check_inside_blocks(host, &mut collector, movements);
    collector.flush_step();
    let flushed = collector.take_flushed();
    *body = collector.into_body();
    for action in &flushed {
        if !body.alive {
            break;
        }
        run_action(host, body, action);
    }
    // 26.4 `applyEffectsFromBlocks`: after the collected effects and before the rain, the
    // fall step, over the sum of the movements' y (vanilla has no alive check here).
    if accumulate_fall
        && !body.entity.is_player()
        && !body.client_authoritative
        && plank_data::game_data::current() == plank_data::GameVersion::V26_4
    {
        let delta_y: f64 = movements.iter().map(|m| m.to.y - m.from.y).sum();
        let multiplier = fall_multiplier(body.touched_water, body.fluid_heights);
        let context = FallContext {
            pos: body.pos,
            on_ground: body.on_ground,
            effect_pos,
            effect_state,
            support: body.support,
            emission: fall_emission(host.world(), body.entity),
            kind: body.fall_kind,
            is_passenger: body.is_passenger,
        };
        body.landing = fall_step(
            host.world(),
            body.entity,
            &mut body.fall_distance,
            delta_y,
            &context,
            body.in_water,
            multiplier,
        );
    }
    if !body.alive {
        return;
    }
    if is_in_rain(host.world(), body) {
        body.clear_fire();
    }
    if (was_on_fire && !body.is_on_fire()) || (was_freezing && body.ticks_frozen <= 0) {
        play_extinguish_sound(host.world(), body);
    }
    let ignited = body.remaining_fire_ticks > fire_before;
    if !body.is_on_fire() && !ignited {
        body.remaining_fire_ticks = -body.fire_immune_ticks();
    }
}

/// `EntityFluidInteraction.getFallDistanceMultiplier`: 0 when a fluid whose multiplier is 0
/// (water) was touched while moving, else the minimum multiplier of the fluids whose height
/// over the box bottom is positive (water 0, lava 0.5, any other 1).
pub fn fall_multiplier(touched_water: bool, heights: FluidHeights) -> f64 {
    if touched_water {
        return 0.0;
    }
    let mut multiplier = 1.0_f64;
    if heights.water > 0.0 {
        multiplier = multiplier.min(0.0);
    }
    if heights.lava > 0.0 {
        multiplier = multiplier.min(0.5);
    }
    multiplier
}

/// The movement emission facts of the entity (the `hit_ground` event's context).
fn fall_emission(world: &dyn BlockWorld, entity: EntityRef) -> MovementEmissionFacts {
    match entity {
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .map_or(MovementEmissionFacts::NONE, |e| MoveFacts::of(e).emission),
        EntityRef::Player(_) => MovementEmissionFacts::NONE,
    }
}

/// The `stepOn` of the block at the legacy on-position: magma and slime act on the body,
/// every other block through the behaviour's hook.
fn step_on(host: &mut dyn ContactHost, body: &mut ContactBody) {
    let world = host.world();
    let on = support::on_pos(world, body.pos, body.support, LEGACY_OFFSET);
    let state = world.state(on);
    if crate::blocks::contact::steps_on_body(state) {
        crate::blocks::contact::step_on_body(host, state, on, body);
    } else {
        let behaviour = world.behaviour();
        behaviour.step_on(world, state, on, body.entity);
        refresh_alive(world, body);
    }
}

/// Marks a stored body dead when its record left the level.
fn refresh_alive(world: &dyn BlockWorld, body: &mut ContactBody) {
    if let EntityRef::Stored(id) = body.entity
        && !stored_alive(world, id)
    {
        body.alive = false;
    }
}

/// `checkInsideBlocks` over the movements of the tick.
fn check_inside_blocks(
    host: &mut dyn ContactHost,
    collector: &mut InsideEffectCollector,
    movements: &[Movement],
) {
    let mut visited = HashSet::new();
    for movement in movements {
        let delta = sub(movement.to, movement.from);
        let mut remaining = MAX_STEPS_PER_MOVEMENT;
        match movement.delta {
            Some(original) if length_sqr(delta) > 0.0 => {
                let mut from = movement.from;
                for axis in axis_step_order(original) {
                    let d = component(delta, axis);
                    if d != 0.0 {
                        let to = with_component(from, axis, component(from, axis) + d);
                        let spent =
                            check_between(host, collector, &mut visited, (from, to), remaining);
                        remaining -= spent;
                        from = to;
                    }
                }
            }
            _ => {
                let part = (movement.from, movement.to);
                let spent =
                    check_between(host, collector, &mut visited, part, MAX_STEPS_PER_MOVEMENT);
                remaining -= spent;
            }
        }
        if remaining <= 0 {
            let part = (movement.to, movement.to);
            check_between(host, collector, &mut visited, part, 1);
        }
        if !collector.body.alive {
            break;
        }
    }
}

/// One part `(from, to)` of a movement: the blocks the box crosses, at most `max_steps`
/// steps. Returns the last step visited + 1 (the budget spent).
fn check_between(
    host: &mut dyn ContactHost,
    collector: &mut InsideEffectCollector,
    visited: &mut HashSet<BlockPos>,
    (from, to): (Vec3, Vec3),
    max_steps: i32,
) -> i32 {
    let deflate = f64::from(1.0e-5_f32);
    let b = collector.body.box_at(to);
    let area = [
        b[0] + deflate,
        b[1] + deflate,
        b[2] + deflate,
        b[3] - deflate,
        b[4] - deflate,
        b[5] - deflate,
    ];
    let limit = 0.999_990_000_000_252_6_f64;
    let precise = from.distance_squared(to) <= limit * limit;
    let mut last = 0;
    for_each_block_intersected_between(from, to, &area, &mut |pos, step| {
        if !collector.body.alive || step >= max_steps {
            return false;
        }
        last = step;
        let world = host.world();
        let state = world.state(pos);
        if is_air(state) || !visited.insert(pos) {
            return true;
        }
        let inside = match inside_shape(state) {
            None => true,
            Some(boxes) => {
                let boxes: Vec<Aabb> = boxes.iter().map(|b| offset(b, pos)).collect();
                collided_with_shape_moving_from(&collector.body, from, to, &boxes)
            }
        };
        let fluid = fluid_state(state);
        let in_fluid = !fluid.is_empty() && {
            let top = f64::from(pos.y) + f64::from(fluid.height(world, pos));
            let fluid_box = [
                f64::from(pos.x),
                f64::from(pos.y),
                f64::from(pos.z),
                f64::from(pos.x) + 1.0,
                top,
                f64::from(pos.z) + 1.0,
            ];
            collided_with_shape_moving_from(&collector.body, from, to, &[fluid_box])
        };
        if inside {
            collector.advance_step(step);
            let entity = collector.body.entity;
            let behaviour = world.behaviour();
            behaviour.entity_inside(world, state, pos, entity, precise, collector);
            for action in collector.take_direct() {
                if !collector.body.alive {
                    break;
                }
                run_action(host, &mut collector.body, &action);
            }
            refresh_alive(host.world(), &mut collector.body);
            // `Entity.onInsideBlock`, the entity's own hook after `entityInside`.
            forward_inside_block(host.world(), collector.body(), state);
        }
        if in_fluid && collector.body.alive {
            collector.advance_step(step);
            if fluid.is_water()
                && plank_data::game_data::current() == plank_data::GameVersion::V26_4
            {
                // `visitedFluidDuringMovement`: water's fall multiplier is 0.
                collector.body.touched_water = true;
            }
            fluid_entity_inside(fluid.is_lava(), collector);
        }
        // 26.4 `Entity.onInsideBlock`: a `#fall_damage_resetting` block whose inside shape
        // the position path enters resets the fall distance (26.3 does it with a clip ray
        // inside `Entity.move`).
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4
            && crate::blocks::families::state::in_static_tag(
                state,
                "minecraft:fall_damage_resetting",
            )
            && centre_enters(state, pos, from, to)
        {
            collector.body.fall_distance = 0.0;
        }
        true
    });
    last + 1
}

/// `FluidState.entityInside`: water extinguishes; lava clears freezing, ignites and hurts.
fn fluid_entity_inside(lava: bool, collector: &mut InsideEffectCollector) {
    if lava {
        collector.apply(InsideEffect::ClearFreeze);
        collector.apply(InsideEffect::LavaIgnite);
        collector.run_after(InsideEffect::LavaIgnite, ContactAction::LavaHurt);
    } else {
        collector.apply(InsideEffect::Extinguish);
    }
}

/// `getEntityInsideCollisionShape` relative to the block: `None` for the full cube (every
/// block but the cauldrons and tripwire strings), the content of a cauldron (an empty cauldron
/// has none), a string's outline shape (an entity above the string does not touch it).
pub fn inside_shape(state: u16) -> Option<Vec<Aabb>> {
    let content = match name(state) {
        // `EndPortalBlock.getEntityInsideCollisionShape`: its 6 to 12 pixel slab (M12 Q2).
        "minecraft:end_portal" => return Some(vec![[0.0, 6.0 / 16.0, 0.0, 1.0, 12.0 / 16.0, 1.0]]),
        "minecraft:cauldron" => return Some(Vec::new()),
        "minecraft:tripwire" => {
            return Some(
                plank_data::physics::state(state)
                    .map_or_else(Vec::new, |p| p.outline_shape().to_vec()),
            );
        }
        "minecraft:lava_cauldron" => 15.0 / 16.0,
        "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
            let level = f64::from(get_int(state, "level").unwrap_or(1));
            (6.0 + level * 3.0) / 16.0
        }
        _ => return None,
    };
    Some(vec![[
        2.0 / 16.0,
        4.0 / 16.0,
        2.0 / 16.0,
        14.0 / 16.0,
        content,
        14.0 / 16.0,
    ]])
}

/// `Entity.mayInteract(level, pos)` as far as the world border goes: a player changes nothing
/// outside it, other entities are not held by it.
fn may_change(world: &dyn BlockWorld, entity: EntityRef, pos: BlockPos) -> bool {
    !matches!(entity, EntityRef::Player(_)) || world.world_border().is_within_bounds_block(pos)
}

/// Runs one action of the pass on `body`.
fn run_action(host: &mut dyn ContactHost, body: &mut ContactBody, action: &ContactAction) {
    match action {
        ContactAction::Effect(effect) => apply_effect(host.world(), body, *effect),
        ContactAction::Hurt { kind, amount } => {
            host.hurt(body, &DamageSource::of(kind), *amount);
        }
        ContactAction::LavaHurt => lava_hurt(host, body),
        ContactAction::EffectUnlessInvulnerable {
            effect,
            duration,
            damage,
        } => {
            if !host.is_invulnerable_to(body, &DamageSource::of(damage)) {
                body.added_effects.push((*effect, *duration));
            }
        }
        ContactAction::LowerCauldron(pos) => {
            if body.is_on_fire() && may_change(host.world(), body.entity, *pos) {
                crate::blocks::contact::lower_cauldron_on_fire(host.world(), *pos);
            }
        }
        ContactAction::MeltPowderSnow(pos) => {
            let world = host.world();
            if body.is_on_fire()
                && (world.context_ref().rules.mob_griefing || body.entity.is_player())
                && may_change(world, body.entity, *pos)
            {
                crate::world::destroy_block(
                    world,
                    *pos,
                    false,
                    None,
                    crate::world::flags::UPDATE_LIMIT,
                );
            }
        }
    }
}

/// `ThrownEnderpearl.onInsideBlock`: a thrown pearl inside an end gateway forwards the block
/// to its player owner. Both versions run the owner's `enter_block` trigger; 26.4's
/// `ServerPlayer.onInsideBlock` also resets the owner's fall distance, an end gateway being a
/// fall-damage-resetting portal (26.3 has no such rule).
fn forward_inside_block(world: &mut dyn BlockWorld, body: &ContactBody, state: u16) {
    if !is_type(body.type_id, "minecraft:ender_pearl") || name(state) != "minecraft:end_gateway" {
        return;
    }
    let EntityRef::Stored(id) = body.entity else {
        return;
    };
    let Some(owner) = world
        .context_ref()
        .entities
        .get(id)
        .and_then(|entity| match &entity.kind {
            EntityKind::Projectile(projectile) => projectile.common.owner,
            _ => None,
        })
    else {
        return;
    };
    let Some(player) = world
        .players()
        .iter()
        .find(|facts| facts.uuid == owner)
        .map(|facts| facts.entity_id)
    else {
        return;
    };
    world
        .context()
        .events
        .entities
        .push(EntityEvent::PlayerInsideBlock {
            player,
            state,
            reset_fall: plank_data::game_data::current() == plank_data::GameVersion::V26_4,
        });
}

/// `InsideBlockEffectType.effect` on `body`.
fn apply_effect(world: &mut dyn BlockWorld, body: &mut ContactBody, effect: InsideEffect) {
    match effect {
        InsideEffect::Freeze => {
            body.in_powder_snow = true;
            if body.can_freeze {
                body.ticks_frozen = TICKS_REQUIRED_TO_FREEZE.min(body.ticks_frozen + 1);
            }
        }
        InsideEffect::ClearFreeze => body.ticks_frozen = 0,
        InsideEffect::FireIgnite => fire_ignite(world, body),
        InsideEffect::LavaIgnite => {
            if !body.fire_immune {
                body.ignite_for_seconds(15.0);
            }
        }
        InsideEffect::Extinguish => body.clear_fire(),
    }
}

/// `BaseFireBlock.fireIgnite`: negative fire ticks count up by 1; a player already at 0 or
/// more gains `nextInt(1, 3)` ticks from the level random; at 0 or more the entity burns for
/// 8 s.
pub fn fire_ignite(world: &mut dyn BlockWorld, body: &mut ContactBody) {
    if body.fire_immune {
        return;
    }
    if body.remaining_fire_ticks < 0 {
        body.set_fire_ticks(body.remaining_fire_ticks + 1);
    } else if body.entity.is_player() {
        let extra = world.context().random.next_int_origin_bound(1, 3);
        body.set_fire_ticks(body.remaining_fire_ticks + extra);
    }
    if body.remaining_fire_ticks >= 0 {
        body.ignite_for_seconds(8.0);
    }
}

/// `Entity.lavaHurt`: 4.0 `lava` unless fire immune; a successful hurt plays
/// `entity.generic.burn` (0.4, 2 + 0.4 × the entity random) — for an item only on the
/// killing hurt or every 10 ticks (S5, D13).
fn lava_hurt(host: &mut dyn ContactHost, body: &mut ContactBody) {
    if body.fire_immune || !host.hurt(body, &DamageSource::of("minecraft:lava"), 4.0) {
        return;
    }
    if is_type(body.type_id, "minecraft:item") && body.alive && body.tick_count % 10 != 0 {
        return;
    }
    let world = host.world();
    let pitch = 2.0 + world.context().entity_random.next_float() * 0.4;
    play_sound(world, body, BURN_SOUND, 0.4, pitch);
}

/// The burning part of `Entity.baseTick` on `body`: a burning fire-immune entity is put
/// out; otherwise, every tick whose fire ticks are a multiple of 20 (not in lava), 1.0
/// `on_fire`, then one fire tick less.
pub fn burn_tick(host: &mut dyn ContactHost, body: &mut ContactBody, in_lava: bool) {
    // `Entity.baseTick`: the extinguish sound cooldown counts down every tick.
    body.extinguish_sound_cooldown -= 1;
    if body.remaining_fire_ticks <= 0 {
        return;
    }
    if body.fire_immune {
        body.clear_fire();
        return;
    }
    if body.remaining_fire_ticks % 20 == 0 && !in_lava {
        host.hurt(body, &DamageSource::of("minecraft:on_fire"), 1.0);
    }
    body.set_fire_ticks(body.remaining_fire_ticks - 1);
}

/// The part of `Entity.baseTick` after the fluid update for the non-living stored entity
/// `id` (D11; `in_lava` from that update): burning ([`burn_tick`]), the fall distance halved
/// in lava, the discard below `min_y − 64` (Paper's default void damage), then the on-fire
/// shared flag (bit 0 of data 0) following the fire ticks.
pub fn base_tick_stored(world: &mut dyn BlockWorld, id: i32, in_lava: bool) {
    let Some(mut body) = ContactBody::of_stored(world, id) else {
        return;
    };
    // `Entity.baseTick` clears the powder snow flag (the inside pass sets it again).
    if let Some(base) = world.context().entities.get_mut(id).map(|e| &mut e.base) {
        base.was_in_powder_snow = base.in_powder_snow;
        base.in_powder_snow = false;
        body.in_powder_snow = false;
    }
    let before = body.clone();
    burn_tick(&mut WorldHost(world), &mut body, in_lava);
    if !body.alive {
        return;
    }
    // 26.4's fluid multiplier replaces this halving.
    if in_lava && plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        body.fall_distance *= 0.5;
    }
    write_back(world, &before, &body);
    if body.pos.y < f64::from(world.min_y() - 64)
        || world
            .context_ref()
            .environment
            .at_nether_ceiling_void(body.pos.y)
    {
        remove_entity(world, id, RemovalReason::Discarded);
        return;
    }
    let Some(base) = world.context().entities.get_mut(id).map(|e| &mut e.base) else {
        return;
    };
    if let Some(index) = crate::entity::data::index(base.type_id, "DATA_SHARED_FLAGS_ID") {
        let old = match base.data.get(index) {
            Some(crate::entity::data::DataValue::Byte(flags)) => Some(*flags),
            _ => None,
        };
        let flags = old.unwrap_or(0);
        let flags = if body.remaining_fire_ticks > 0 {
            flags | 1
        } else {
            flags & !1
        };
        if old.is_some() || flags != 0 {
            base.data
                .set(index, crate::entity::data::DataValue::Byte(flags));
        }
    }
}

/// `Entity.isInRain`: rain at the block position or at the top of the box.
pub fn is_in_rain(world: &dyn BlockWorld, body: &ContactBody) -> bool {
    let feet = BlockPos::new(floor(body.pos.x), floor(body.pos.y), floor(body.pos.z));
    let top = BlockPos::new(
        floor(body.pos.x),
        floor(body.pos.y + f64::from(body.height)),
        floor(body.pos.z),
    );
    crate::world::weather::is_raining_at(world, feet)
        || crate::world::weather::is_raining_at(world, top)
}

/// `Entity.playEntityOnFireExtinguishedSound`: 26.3 plays through the level even for a
/// silent entity; 26.4 plays at most once per 20 ticks and never for a silent entity (the
/// cooldown is still set), with no pitch draws when it does not play.
pub fn play_extinguish_sound(world: &mut dyn BlockWorld, body: &mut ContactBody) {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        if body.extinguish_sound_cooldown > 0 {
            return;
        }
        body.extinguish_sound_cooldown = 20;
        if body.silent {
            return;
        }
    }
    let pitch = {
        let random = &mut world.context().entity_random;
        1.6 + (random.next_float() - random.next_float()) * 0.4
    };
    if let Some(sound) = crate::blocks::sign::sound_id(EXTINGUISH_SOUND) {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: body.sound_source(),
            pos: body.pos,
            volume: 0.7,
            pitch,
            except: None,
        });
    }
}

/// A sound at the body heard by everyone in range, the entity itself included (nothing for a
/// silent entity); see [`play_entity_sound`] for the form that skips a player.
pub fn play_sound(
    world: &mut dyn BlockWorld,
    body: &ContactBody,
    sound: &str,
    volume: f32,
    pitch: f32,
) {
    if !body.silent {
        push_sound(world, body, sound, volume, pitch, None);
    }
}

/// `Entity.playSound(sound, volume, pitch)`: [`play_sound`], except that a player's sound is
/// not sent to that player (`Player.playSound` passes itself as the excluded listener; its
/// client plays the sound on its own).
pub fn play_entity_sound(
    world: &mut dyn BlockWorld,
    body: &ContactBody,
    sound: &str,
    volume: f32,
    pitch: f32,
) {
    // `Player.playSound` overrides the form that reads the silent flag.
    match body.entity {
        EntityRef::Player(id) => push_sound(world, body, sound, volume, pitch, Some(id)),
        EntityRef::Stored(_) if !body.silent => {
            push_sound(world, body, sound, volume, pitch, None);
        }
        EntityRef::Stored(_) => {}
    }
}

fn push_sound(
    world: &mut dyn BlockWorld,
    body: &ContactBody,
    sound: &str,
    volume: f32,
    pitch: f32,
    except: Option<i32>,
) {
    let Some(sound) = crate::blocks::sign::sound_id(sound) else {
        return;
    };
    world.context().events.entities.push(EntityEvent::Sound {
        sound,
        source: body.sound_source(),
        pos: body.pos,
        volume,
        pitch,
        except,
    });
}

/// Whether `type_id` is the entity type `name`.
pub fn is_type(type_id: i32, name: &str) -> bool {
    plank_data::entities::entity_type_id(name).is_some_and(|id| i32::from(id) == type_id)
}

// =============================================================================================
// Geometry
// =============================================================================================

/// `BlockGetter.forEachBlockIntersectedBetween(from, to, area)`: a short move (under 0.99999
/// blocks) visits the blocks of `area` (the box at `to`) as step 0; a longer one walks the
/// grid cells the box's minimum corner crosses, visiting at each the cells the box covers
/// from there (steps 1, 2, ...), then the rest of `area` as the next step. Each cell once;
/// `visit` returns `false` to stop (and so does this function).
pub fn for_each_block_intersected_between(
    from: Vec3,
    to: Vec3,
    area: &Aabb,
    visit: &mut dyn FnMut(BlockPos, i32) -> bool,
) -> bool {
    let delta = sub(to, from);
    let short = 0.999_99_f32 * 0.999_99_f32;
    if length_sqr(delta) < f64::from(short) {
        return between_closed(area).into_iter().all(|pos| visit(pos, 0));
    }
    let mut seen = HashSet::new();
    let min = Vec3::new(area[0], area[1], area[2]);
    let start = sub(min, delta);
    let step = collisions_along_travel(&mut seen, (start, min), area, visit);
    if step < 0 {
        return false;
    }
    between_closed(area)
        .into_iter()
        .filter(|pos| !seen.contains(pos))
        .all(|pos| visit(pos, step + 1))
}

/// `addCollisionsAlongTravel`: a grid walk of `from → to`; returns the last step, or −1 when
/// `visit` stopped.
fn collisions_along_travel(
    seen: &mut HashSet<BlockPos>,
    (from, to): (Vec3, Vec3),
    area: &Aabb,
    visit: &mut dyn FnMut(BlockPos, i32) -> bool,
) -> i32 {
    let d = sub(to, from);
    let mut cell = [floor(from.x), floor(from.y), floor(from.z)];
    let start = [from.x, from.y, from.z];
    let dv = [d.x, d.y, d.z];
    let mut sign = [0; 3];
    let mut delta_t = [f64::MAX; 3];
    let mut next_t = [0.0; 3];
    for axis in 0..3 {
        sign[axis] = if dv[axis] > 0.0 {
            1
        } else if dv[axis] < 0.0 {
            -1
        } else {
            0
        };
        if sign[axis] != 0 {
            delta_t[axis] = f64::from(sign[axis]) / dv[axis];
        }
        let frac = start[axis] - start[axis].floor();
        next_t[axis] = delta_t[axis] * if sign[axis] > 0 { 1.0 - frac } else { frac };
    }
    let edge = f64::from(1.0e-5_f32);
    let size = [area[3] - area[0], area[4] - area[1], area[5] - area[2]];
    let mut step = 0;
    while next_t.iter().any(|&t| t <= 1.0) {
        let axis = if next_t[0] < next_t[1] {
            if next_t[0] < next_t[2] { 0 } else { 2 }
        } else if next_t[1] < next_t[2] {
            1
        } else {
            2
        };
        cell[axis] += sign[axis];
        next_t[axis] += delta_t[axis];
        let lo = [f64::from(cell[0]), f64::from(cell[1]), f64::from(cell[2])];
        let unit = [lo[0], lo[1], lo[2], lo[0] + 1.0, lo[1] + 1.0, lo[2] + 1.0];
        let Some(hit) = clip(&unit, from, to) else {
            continue;
        };
        step += 1;
        let hit = [hit.x, hit.y, hit.z];
        let mut end = [0; 3];
        for axis in 0..3 {
            let c = hit[axis].clamp(lo[axis] + edge, lo[axis] + 1.0 - edge);
            end[axis] = floor(c + size[axis]);
        }
        for bx in cell[0]..=end[0] {
            for by in cell[1]..=end[1] {
                for bz in cell[2]..=end[2] {
                    let pos = BlockPos::new(bx, by, bz);
                    if seen.insert(pos) && !visit(pos, step) {
                        return -1;
                    }
                }
            }
        }
    }
    step
}

/// `BlockPos.betweenClosed(area)`: X fastest, then Y, then Z.
pub fn between_closed(area: &Aabb) -> Vec<BlockPos> {
    let (x0, y0, z0) = (floor(area[0]), floor(area[1]), floor(area[2]));
    let (x1, y1, z1) = (floor(area[3]), floor(area[4]), floor(area[5]));
    let mut out = Vec::new();
    for z in z0..=z1 {
        for y in y0..=y1 {
            for x in x0..=x1 {
                out.push(BlockPos::new(x, y, z));
            }
        }
    }
    out
}

/// `AABB.clip(from, to)`: where the segment enters the box (`None` when it starts inside or
/// misses).
pub fn clip(area: &Aabb, from: Vec3, to: Vec3) -> Option<Vec3> {
    const E: f64 = 1.0e-7;
    let dir = [to.x - from.x, to.y - from.y, to.z - from.z];
    let start = [from.x, from.y, from.z];
    let mut best = 1.0;
    let mut hit = false;
    for axis in 0..3 {
        let plane = if dir[axis] > E {
            area[axis]
        } else if dir[axis] < -E {
            area[axis + 3]
        } else {
            continue;
        };
        let along = (plane - start[axis]) / dir[axis];
        let (o1, o2) = match axis {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        let p1 = start[o1] + along * dir[o1];
        let p2 = start[o2] + along * dir[o2];
        if 0.0 < along
            && along < best
            && area[o1] - E < p1
            && p1 < area[o1 + 3] + E
            && area[o2] - E < p2
            && p2 < area[o2 + 3] + E
        {
            best = along;
            hit = true;
        }
    }
    hit.then(|| {
        Vec3::new(
            start[0] + best * dir[0],
            start[1] + best * dir[1],
            start[2] + best * dir[2],
        )
    })
}

/// `Entity.collidedWithShapeMovingFrom(from, to, boxes)`: the box at `from` moved along
/// `to − from` meets one of `boxes` (`AABB.collidedAlongVector`).
pub fn collided_with_shape_moving_from(
    body: &ContactBody,
    from: Vec3,
    to: Vec3,
    boxes: &[Aabb],
) -> bool {
    let b = body.box_at(from);
    let centre = Vec3::new(
        f64::midpoint(b[0], b[3]),
        f64::midpoint(b[1], b[4]),
        f64::midpoint(b[2], b[5]),
    );
    let end = Vec3::new(
        centre.x + (to.x - from.x),
        centre.y + (to.y - from.y),
        centre.z + (to.z - from.z),
    );
    let half = [
        (b[3] - b[0]) * 0.5,
        (b[4] - b[1]) * 0.5,
        (b[5] - b[2]) * 0.5,
    ];
    boxes.iter().any(|shape| {
        let inflated = [
            shape[0] - half[0],
            shape[1] - half[1],
            shape[2] - half[2],
            shape[3] + half[0],
            shape[4] + half[1],
            shape[5] + half[2],
        ];
        contains(&inflated, end)
            || contains(&inflated, centre)
            || clip(&inflated, centre, end).is_some()
    })
}

/// `state.getEntityInsideCollisionShape(...).clip(from, to, pos) != null`: the position path
/// enters the block's inside shape (the full cube unless the block overrides it).
pub fn centre_enters(state: u16, pos: BlockPos, from: Vec3, to: Vec3) -> bool {
    let at = |b: &[f64; 6]| {
        [
            b[0] + f64::from(pos.x),
            b[1] + f64::from(pos.y),
            b[2] + f64::from(pos.z),
            b[3] + f64::from(pos.x),
            b[4] + f64::from(pos.y),
            b[5] + f64::from(pos.z),
        ]
    };
    match inside_shape(state) {
        None => clip(&at(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]), from, to).is_some(),
        Some(boxes) => boxes.iter().any(|b| clip(&at(b), from, to).is_some()),
    }
}

/// `AABB.contains(point)`: min inclusive, max exclusive.
fn contains(b: &Aabb, p: Vec3) -> bool {
    p.x >= b[0] && p.x < b[3] && p.y >= b[1] && p.y < b[4] && p.z >= b[2] && p.z < b[5]
}

/// Whether the box `box_from` swept from `from` to `to` touches a fluid whose fall-distance
/// multiplier is 0 (water): `EntityFluidInteraction.visitedFluidDuringMovement` marks it in
/// the inside-block pass and `getFallDistanceMultiplier` then zeroes the fall distance even
/// when the entity is not in the fluid at the end of the move. The walk is the official one
/// (blocks between the positions, with the box at `to`); each fluid is tested against the box
/// at `from` (`Entity.collidedWithFluid`).
pub fn touched_zero_fall_fluid(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    box_from: &Aabb,
    box_to: &Aabb,
) -> bool {
    let mut touched = false;
    for_each_block_intersected_between(from, to, box_to, &mut |pos, _| {
        let fluid = fluid_state(world.state(pos));
        if fluid.is_empty() || !fluid.is_water() {
            return true;
        }
        let top = f64::from(pos.y) + f64::from(fluid.height(world, pos));
        let shape = [
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(pos.z),
            f64::from(pos.x) + 1.0,
            top,
            f64::from(pos.z) + 1.0,
        ];
        if swept_box_hits(box_from, from, to, &shape) {
            touched = true;
            return false;
        }
        true
    });
    touched
}

/// `AABB.collidedAlongVector(vector, [shape])`: the box at `from` moved by `to − from` meets
/// `shape` (the shape inflated by the box's half size, minus an epsilon).
fn swept_box_hits(box_from: &Aabb, from: Vec3, to: Vec3, shape: &Aabb) -> bool {
    const E: f64 = 1.0e-7;
    let half = [
        (box_from[3] - box_from[0]) * 0.5,
        (box_from[4] - box_from[1]) * 0.5,
        (box_from[5] - box_from[2]) * 0.5,
    ];
    let centre = Vec3::new(
        f64::midpoint(box_from[0], box_from[3]),
        f64::midpoint(box_from[1], box_from[4]),
        f64::midpoint(box_from[2], box_from[5]),
    );
    let end = Vec3::new(
        centre.x + (to.x - from.x),
        centre.y + (to.y - from.y),
        centre.z + (to.z - from.z),
    );
    let inflated = [
        shape[0] - half[0] + E,
        shape[1] - half[1] + E,
        shape[2] - half[2] + E,
        shape[3] + half[0] - E,
        shape[4] + half[1] - E,
        shape[5] + half[2] - E,
    ];
    contains(&inflated, centre)
        || contains(&inflated, end)
        || clip(&inflated, centre, end).is_some()
}

/// A relative box moved to the block `pos`.
fn offset(b: &Aabb, pos: BlockPos) -> Aabb {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    [b[0] + x, b[1] + y, b[2] + z, b[3] + x, b[4] + y, b[5] + z]
}

/// `Direction.axisStepOrder(v)`: Y, then the lateral axis with the larger magnitude (X on a
/// tie), then the other (0 = X, 1 = Y, 2 = Z).
pub fn axis_step_order(v: Vec3) -> [usize; 3] {
    if v.x.abs() < v.z.abs() {
        [1, 2, 0]
    } else {
        [1, 0, 2]
    }
}

fn component(v: Vec3, axis: usize) -> f64 {
    match axis {
        0 => v.x,
        1 => v.y,
        _ => v.z,
    }
}

fn with_component(v: Vec3, axis: usize, value: f64) -> Vec3 {
    match axis {
        0 => Vec3::new(value, v.y, v.z),
        1 => Vec3::new(v.x, value, v.z),
        _ => Vec3::new(v.x, v.y, value),
    }
}

/// `a − b`.
pub(crate) fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

/// `lengthSqr`.
pub(crate) fn length_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.y * v.y + v.z * v.z
}

#[cfg(test)]
mod tests;
