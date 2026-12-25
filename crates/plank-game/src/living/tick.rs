//! The living tick (M10 design D8, D24 living side, D25, D33): the players' `commonTick` part
//! at the start of the entity phase ([`common_tick`]) and the player living tick of step 6b″
//! ([`player_tick`]: the base tick, effects, the combat tracker, `aiStep`, the turtle helmet
//! and cooldowns), plus the fall rules of the move handler ([`check_fall`], [`fall_damage`]),
//! movement exhaustion and the `set_health` cadence ([`HealthSync`]).
//!
//! The entity-level state vanilla keeps on `Entity` for a player (fire ticks, air, frozen
//! ticks, fall distance, the tick count, the server-side motion and the location-effect memory)
//! is a [`PlayerBody`]; the application owns it beside the player's [`LivingState`].
//!
//! Every hurt the tick asks for goes through [`damage::hurt`] at once, in vanilla's order; the
//! [`TickReport`] lists them too (the caller and the tests read the cadence from it). The
//! per-tick fluid facts (eyes in water, in water, in lava) come from the caller
//! ([`TickInput`]), which reads them through `entity::physics::fluid`.
//!
//! The item-use update (D29, [`crate::inventory::use_state::updating_using_item`]) runs after
//! the effects and `FoodData.tick` (D28, [`super::food::tick`]) after the cooldowns. Not here
//! (their owners fill them): the attack-strength ticker (D36) and the take-XP delay (D15).

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, GameMode, Vec3};

use super::damage::{self, DamageSource};
use super::effects::MobEffectInstance;
use super::{LivingCtx, LivingEvent, LivingState};
use crate::attribute::definitions::names;
use crate::attribute::{AttributeModifier, Operation};
use crate::enchant::EQUIPMENT_ORDER;
use crate::enchant::condition::EntityFacts;
use crate::enchant::location::{
    EnchantOutcome, LocationEffectState, facts_from_world, run_location_changed,
    run_location_changed_slot, run_tick_effects, stop_location_based_effects, with_level_random,
};
use crate::entity::EntityRef;
use crate::entity::mount;
use crate::entity::physics::fluid;
use crate::entity::physics::inside::{self, ContactBody, ContactHost};
use crate::entity::physics::movement::{FallDamage, Movement};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::events::{SoundSource, WorldEvent};

pub use super::state::{MAX_AIR, PLAYER_FIRE_IMMUNE_TICKS};

/// `Entity.getTicksRequiredToFreeze` (140).
pub const TICKS_REQUIRED_TO_FREEZE: i32 = 140;
/// Paper's `collisions.max-entity-collisions` default: at most 8 pushes per tick.
pub const MAX_ENTITY_COLLISIONS: usize = 8;
/// `LivingEntity.SPEED_MODIFIER_POWDER_SNOW_ID`.
pub const POWDER_SNOW_MODIFIER_ID: &str = "minecraft:powder_snow";

/// The motion a standing player's server side keeps (gravity 0.08 times the 0.98 drag): what a
/// hurt without knockback syncs (D26, S12).
pub fn resting_motion() -> Vec3 {
    Vec3::new(0.0, -0.08 * f64::from(0.98_f32), 0.0)
}

/// The per-tick memory of a player beside its [`LivingState`] (which holds the saved fire
/// ticks, air, frozen ticks and fall distance); see the module documentation.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent entity flags"
)]
pub struct PlayerBody {
    /// `wasInPowderSnow`.
    pub was_in_powder_snow: bool,
    /// `isInPowderSnow` (set by the contact pass, cleared at the start of the base tick).
    pub is_in_powder_snow: bool,
    /// `wasTouchingWater` (the fluid pass keeps it).
    pub was_touching_water: bool,
    /// The heights of the last fluid update (the trackers 26.4's fall multiplier and
    /// 26.3's water state read between living ticks).
    pub fluid_heights: crate::entity::physics::fluid::FluidHeights,
    /// `stuckSpeedMultiplier` (cobweb, powder snow, sweet berry bush; zero when free).
    pub stuck_speed: Vec3,
    /// `tickCount` (advanced by the entity phase, [`common_tick_body`]).
    pub tick_count: i32,
    /// The server-side motion (`deltaMovement`), synced to self and trackers when
    /// [`PlayerBody::hurt_marked`] is set.
    pub motion: Vec3,
    /// `hurtMarked`: the next tracker pass sends `set_entity_motion` to viewers and self.
    pub hurt_marked: bool,
    /// `hasImpulse` (set by a knockback): the next tracker pass sends `set_entity_motion` to
    /// the viewers only, when the motion differs from the last one sent that way.
    pub sync_motion: bool,
    /// The two marks above as the entity phase found them ([`common_tick_body`]): Paper's
    /// tracker pass runs before the level's entities and the player's server-side travel
    /// after them, so a mark set by the entity phase (an arrow, an explosion) reaches the
    /// trackers with the motion the travel left (M10b FX2). `(hurt_marked, sync_motion)`.
    pub marks_before_phase: (bool, bool),
    /// The marks the tracker pass left for the end of the server-side travel (set by the
    /// entity phase, see [`PlayerBody::marks_before_phase`]). `(hurt_marked, sync_motion)`.
    pub marks_after_travel: (bool, bool),
    /// `Entity.needsSync`: the next tracker pass runs even off the update interval and
    /// starts the first position step at once (26.4's start-immediately flag). Set by a
    /// push, a knockback, a jump, going to bed and a load. Latched into
    /// [`PlayerBody::needs_sync_before_phase`] at the start of the entity phase.
    pub needs_sync: bool,
    /// `needs_sync` as the entity phase found it: Paper's tracker pass runs before the
    /// phase and Plank's after it, so the pass reads this one (and clears it); a mark set
    /// during the phase counts in the next pass.
    pub needs_sync_before_phase: bool,
    /// `extinguishSoundCooldown` (26.4).
    pub extinguish_sound_cooldown: i32,
    /// The location-based enchantment memory (`activeLocationDependentEnchantments`).
    pub location: LocationEffectState,
    /// `lastPos` of `LivingEntity.baseTick`: the block of the last location-changed run.
    pub last_block: Option<BlockPos>,
    /// The game time of the last player tick, to notice a frozen game.
    pub last_game_time: Option<i64>,
    /// The equipment stacks of the last `detectEquipmentUpdates` (`lastEquipmentItems`
    /// beside `lastArmorItemStacks`/`lastHandItemStacks`), in [`EQUIPMENT_ORDER`]: a slot
    /// whose stack differs stops its old location effects and runs the new stack's at once.
    pub applied_equipment: Vec<ItemStack>,
}

impl Default for PlayerBody {
    fn default() -> Self {
        Self::new_player()
    }
}

impl PlayerBody {
    /// A fresh player at rest.
    pub fn new_player() -> Self {
        Self {
            was_in_powder_snow: false,
            is_in_powder_snow: false,
            was_touching_water: false,
            fluid_heights: crate::entity::physics::fluid::FluidHeights::default(),
            stuck_speed: Vec3::ZERO,
            tick_count: 0,
            motion: resting_motion(),
            hurt_marked: false,
            sync_motion: false,
            marks_before_phase: (false, false),
            marks_after_travel: (false, false),
            needs_sync: false,
            needs_sync_before_phase: false,
            extinguish_sound_cooldown: 0,
            location: LocationEffectState::default(),
            last_block: None,
            last_game_time: None,
            applied_equipment: vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()],
        }
    }
}

/// Whether the entity burns (`isOnFire`, shared flag bit 0).
pub fn is_on_fire(state: &LivingState) -> bool {
    state.fire_ticks > 0
}

/// `igniteForTicks`: the fire ticks become at least `ticks`, stored as
/// [`set_fire_ticks`] does.
pub fn ignite_for_ticks(state: &mut LivingState, ticks: i32, invulnerable: bool) {
    if state.fire_ticks < ticks {
        set_fire_ticks(state, ticks, invulnerable);
    }
}

/// `setRemainingFireTicks`: a player with the `invulnerable` ability keeps at most 1.
pub fn set_fire_ticks(state: &mut LivingState, ticks: i32, invulnerable: bool) {
    state.fire_ticks = if invulnerable { ticks.min(1) } else { ticks };
}

/// `isFullyFrozen`.
pub fn is_fully_frozen(state: &LivingState) -> bool {
    state.ticks_frozen >= TICKS_REQUIRED_TO_FREEZE
}

/// D8 (a): the part of `Entity.tick` vanilla runs for a player in the entity list:
/// `invulnerable_time − 1` and `damage_cooldown − 1`.
pub fn common_tick(state: &mut LivingState) {
    if state.invulnerable_time > 0 {
        state.invulnerable_time -= 1;
    }
    if state.damage_cooldown > 0 {
        state.damage_cooldown -= 1;
    }
}

/// D8 (a), the body part: `++tickCount` (`ServerLevel.tickNonPassenger`); the motion marks
/// set so far are remembered as set before the entity phase
/// ([`PlayerBody::marks_before_phase`], M10b FX2).
pub fn common_tick_body(body: &mut PlayerBody) {
    body.tick_count = body.tick_count.wrapping_add(1);
    body.marks_before_phase = (body.hurt_marked, body.sync_motion);
    // `needsSync` as the entity phase found it: the tracker pass reads this one and
    // clears it, so a mark set later in the phase counts in the next pass.
    body.needs_sync_before_phase = body.needs_sync;
    body.needs_sync = false;
}

/// What the player tick reads about the player that neither the living state nor the body
/// holds: the position and box, the game mode, the fluid facts and the moves of this tick.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the player this tick"
)]
pub struct TickInput {
    /// The feet position.
    pub feet: Vec3,
    /// The eye position.
    pub eyes: Vec3,
    /// The box (standing or crouching).
    pub bounding_box: Aabb,
    /// The game mode.
    pub game_mode: GameMode,
    /// Whether the player flies (`abilities.flying`).
    pub flying: bool,
    /// The eyes are in water (`isEyeInFluid(WATER)`): filled by the tick from the fluid
    /// pass (a value given is replaced).
    pub eyes_in_water: bool,
    /// The box touches water (`isInWater`): filled by the tick.
    pub in_water: bool,
    /// The box touches lava (`isInLava`): filled by the tick.
    pub in_lava: bool,
    /// The moves accepted since the last tick (`from`, `to`), for the contact pass.
    pub movements: Vec<(Vec3, Vec3)>,
    /// The other players' entity ids and boxes in index order, for pushing (spectators left
    /// out).
    pub others: Vec<(i32, Aabb)>,
}

impl TickInput {
    /// A standing survival player at `feet` (0.6 by 1.8, eyes at 1.62), out of every fluid.
    pub fn standing(feet: Vec3) -> Self {
        Self {
            feet,
            eyes: Vec3::new(feet.x, feet.y + 1.62, feet.z),
            bounding_box: [
                feet.x - 0.3,
                feet.y,
                feet.z - 0.3,
                feet.x + 0.3,
                feet.y + 1.8,
                feet.z + 0.3,
            ],
            game_mode: GameMode::Survival,
            flying: false,
            eyes_in_water: false,
            in_water: false,
            in_lava: false,
            movements: Vec::new(),
            others: Vec::new(),
        }
    }
}

/// One step of the player tick, in the order it ran (the `living_tick_order` pin).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickStep {
    /// The enchantments' `tick` effects.
    EnchantTick,
    /// Burning (`Entity.baseTick`).
    Burning,
    /// `checkBelowWorld`.
    Void,
    /// `isInWall`.
    Suffocation,
    /// Air and drowning.
    Air,
    /// The location-changed enchantment hook (the block changed).
    LocationChanged,
    /// Hurt time and `tickDeath`.
    HurtTime,
    /// `tickEffects`.
    Effects,
    /// The combat tracker's recheck (every 20 ticks).
    CombatRecheck,
    /// Peaceful regeneration.
    PeacefulRegeneration,
    /// The fall-distance resets of `aiStep`.
    FallResets,
    /// `applyEffectsFromBlocks`.
    BlockEffects,
    /// Freezing and the powder-snow slowdown.
    Freezing,
    /// `pushEntities`.
    Pushing,
    /// `refreshDirtyAttributes`.
    DirtyAttributes,
    /// The turtle helmet.
    TurtleHelmet,
    /// Item cooldowns.
    Cooldowns,
    /// The item-use update (`updatingUsingItem`, D29).
    UseItem,
    /// `detectEquipmentUpdates`: changed slots stop their old location-based effects and
    /// run the new stack's at once (`collectEquipmentChanges`).
    EquipmentChanges,
    /// `FoodData.tick` (D28).
    Food,
}

/// One hurt the tick asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct TickHurt {
    /// The `minecraft:damage_type` key.
    pub kind: String,
    /// The amount asked.
    pub amount: f32,
    /// Whether the pipeline accepted it.
    pub hurt: bool,
}

/// What one player tick did that the caller applies or reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TickReport {
    /// The steps in the order they ran.
    pub steps: Vec<TickStep>,
    /// The hurts asked for, in order.
    pub hurts: Vec<TickHurt>,
    /// The other players pushed: entity id and the motion added (`Entity.push`).
    pub pushes: Vec<(i32, Vec3)>,
    /// Item damage asked by enchantment effects (Soul Speed): slot and amount. Not that of
    /// the tick's equipment detection, which is in `detection_damage`.
    pub item_damage: Vec<(EquipmentSlot, i32)>,
    /// The item damage of the effects the tick's equipment detection started: the worn
    /// stack is the one that detection records.
    pub detection_damage: Vec<(EquipmentSlot, i32)>,
    /// The item cooldown groups that expired (`cooldown <group> 0`).
    pub expired_cooldowns: Vec<String>,
    /// The death time reached 20: the body is due for removal (D31).
    pub body_removal_due: bool,
    /// The eyes are under water and the ridden vehicle throws its rider off
    /// ([`mount::dismounts_underwater`]).
    pub leaves_vehicle: bool,
    /// The portal blocks the contact pass found the player inside (M12 Q2), in call order:
    /// the application marks the player's portal process with them.
    pub portals: Vec<(
        crate::fire::portal::process::PortalKind,
        plank_types::BlockPos,
    )>,
}

/// D33: one player living tick (step 6b″), in vanilla's order; see the module documentation.
pub fn player_tick(
    state: &mut LivingState,
    body: &mut PlayerBody,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
) -> TickReport {
    let mut report = TickReport::default();
    let equipment: Vec<ItemStack> = EQUIPMENT_ORDER
        .iter()
        .map(|slot| ctx.equipment(*slot).clone())
        .collect();
    let mut input = input.clone();
    let input = &mut input;

    follow_frozen_clock(state, body, ctx.world().game_time());

    base_tick(state, body, ctx, input, &equipment, &mut report);

    report.steps.push(TickStep::Effects);
    super::effects::tick_effects(state, ctx);
    // The saturation effect eats: Paper's food hook sends `set_health` at once.
    super::food::flush_syncs(state, ctx);

    report.steps.push(TickStep::UseItem);
    crate::inventory::use_state::updating_using_item(state, ctx);
    report.steps.push(TickStep::EquipmentChanges);
    let worn_before_detection = report.item_damage.len();
    detect_equipment_changes(state, body, ctx, input, &equipment, &mut report);
    report.detection_damage = report.item_damage.split_off(worn_before_detection);
    // M10b (B16): the stuck arrows' decay (`LivingEntity.tick` after the item use).
    super::arrows::tick(state);

    if body.tick_count % 20 == 0 {
        report.steps.push(TickStep::CombatRecheck);
        let game_time = ctx.world().game_time();
        if let Some(duration) = state.combat.recheck_status(game_time) {
            ctx.events().push(LivingEvent::CombatEnd { duration });
        }
    }

    ai_step(state, body, ctx, input, &equipment, &mut report);

    // `Player.tick` tail: the turtle helmet, then the cooldowns.
    report.steps.push(TickStep::TurtleHelmet);
    turtle_helmet(state, ctx, input, &equipment);
    report.steps.push(TickStep::Cooldowns);
    report.expired_cooldowns = state.cooldowns.tick();
    report.steps.push(TickStep::Food);
    if let Some(hurt) = super::food::tick(state, ctx) {
        report.hurts.push(hurt);
    }
    report
}

/// The combat tracker officially counts the player's own ticks, and a player goes on ticking
/// while `/tick freeze` stops the game time the tracker is stamped with here: a player tick
/// at an unchanged game time moves the fight's stamps one tick into the past.
fn follow_frozen_clock(state: &mut LivingState, body: &mut PlayerBody, game_time: i64) {
    if body.last_game_time.replace(game_time) == Some(game_time) && state.combat.taking_damage {
        state.combat.last_damage_time -= 1;
        state.combat.combat_start_time -= 1;
    }
}

/// The living base tick: the enchantments' `tick` effects, `Entity.baseTick` (powder-snow
/// memory, burning, lava, the void), then `LivingEntity.baseTick` (suffocation, air, the
/// location-changed hook, hurt time, `tickDeath`).
#[allow(clippy::too_many_lines, reason = "the base tick in vanilla's order")]
fn base_tick(
    state: &mut LivingState,
    body: &mut PlayerBody,
    ctx: &mut dyn LivingCtx,
    input: &mut TickInput,
    equipment: &[ItemStack],
    report: &mut TickReport,
) {
    let id = ctx.entity_id();
    report.steps.push(TickStep::EnchantTick);
    let known_movement = ctx.known_movement();
    if let Some(facts) = enchant_facts(
        ctx.world(),
        id,
        state,
        body,
        input,
        equipment,
        known_movement,
    ) {
        let outcomes = with_entity_random(ctx.world(), |world, random| {
            with_level_random(world, |world, level_random| {
                run_tick_effects(world, &facts, equipment, level_random, random)
            })
        });
        apply_outcomes(state, ctx, outcomes, report);
    }

    body.was_in_powder_snow = body.is_in_powder_snow;
    body.is_in_powder_snow = false;
    // The fluid pass (CF): water and lava heights, the push, the fall reset in water, the
    // splash; then the eyes.
    let mut contact = contact_body(state, body, ctx, input, equipment);
    let first_tick = body.tick_count <= 1;
    let heights = fluid::update_body(ctx.world(), &mut contact, first_tick);
    input.in_water = heights.in_water;
    input.in_lava = heights.in_lava;
    input.eyes_in_water = fluid::eyes_in_water_at(ctx.world().as_dyn(), input.eyes);
    report.steps.push(TickStep::Burning);
    inside::burn_tick(
        &mut TickHost {
            state: &mut *state,
            ctx: &mut *ctx,
            report: &mut *report,
        },
        &mut contact,
        input.in_lava,
    );
    // 26.4's fluid multiplier replaces this halving.
    if input.in_lava && plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        contact.fall_distance *= 0.5;
    }
    read_back(state, body, &contact);
    report.steps.push(TickStep::Void);
    let min_y = f64::from(ctx.world().min_y());
    // Paper's ceiling branch: in the nether at or above the configured height the void
    // hurt lands too, except on an invulnerable-ability player (the floor branch has no
    // such exemption).
    let ceiling = ctx
        .world()
        .context_ref()
        .environment
        .at_nether_ceiling_void(input.feet.y)
        && !ctx.abilities().invulnerable;
    if input.feet.y < min_y - 64.0 || ceiling {
        hurt(state, ctx, report, "minecraft:out_of_world", 4.0);
    }

    report.steps.push(TickStep::Suffocation);
    let spectator = input.game_mode == GameMode::Spectator;
    if !state.is_dead_or_dying() && !spectator {
        if is_in_wall(
            ctx.world().as_dyn(),
            input.eyes,
            input.bounding_box[3] - input.bounding_box[0],
        ) {
            hurt(state, ctx, report, "minecraft:in_wall", 1.0);
        } else if let Some(amount) =
            border_damage(ctx.world().as_dyn(), input.feet, &input.bounding_box)
        {
            hurt(state, ctx, report, "minecraft:outside_border", amount);
        }
    }
    report.steps.push(TickStep::Air);
    if !state.is_dead_or_dying() {
        tick_air(state, ctx, input, report);
    }
    let block = block_containing(input.feet);
    if !state.is_dead_or_dying() && body.last_block != Some(block) {
        body.last_block = Some(block);
        report.steps.push(TickStep::LocationChanged);
        let known_movement = ctx.known_movement();
        if let Some(facts) = enchant_facts(
            ctx.world(),
            id,
            state,
            body,
            input,
            equipment,
            known_movement,
        ) {
            let mut location = std::mem::take(&mut body.location);
            let outcomes = with_entity_random(ctx.world(), |world, random| {
                with_level_random(world, |world, level_random| {
                    run_location_changed(
                        world,
                        &facts,
                        equipment,
                        &mut location,
                        level_random,
                        random,
                    )
                })
            });
            body.location = location;
            apply_outcomes(state, ctx, outcomes, report);
        }
    }
    report.steps.push(TickStep::HurtTime);
    if state.hurt_time > 0 {
        state.hurt_time -= 1;
    }
    // `LivingEntity.baseTick`: a `lastHurtMob` that is no longer alive is forgotten.
    if let Some((target, _)) = state.last_hurt_mob {
        let alive = match target {
            EntityRef::Player(id) => ctx
                .world()
                .players()
                .iter()
                .any(|p| p.entity_id == id && p.alive),
            EntityRef::Stored(id) => ctx
                .world()
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|entity| entity.base.is_alive()),
        };
        if !alive {
            state.last_hurt_mob = None;
        }
    }
    // `LivingEntity.baseTick`: `lastHurtByMob` is forgotten when its entity is not
    // alive or more than 100 ticks after its stamp.
    if let Some((target, stamp)) = state.last_hurt_by_mob {
        let alive = match target {
            EntityRef::Player(id) => ctx
                .world()
                .players()
                .iter()
                .any(|p| p.entity_id == id && p.alive),
            EntityRef::Stored(id) => ctx
                .world()
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|entity| entity.base.is_alive()),
        };
        if !alive || ctx.world().game_time() - stamp > 100 {
            state.last_hurt_by_mob = None;
        }
    }
    if state.is_dead_or_dying() {
        // `tickDeath`: the body is removed when the death time reaches 20 (D31).
        state.death_time += 1;
        if state.death_time == 20 {
            report.body_removal_due = true;
        }
    }
}

/// `aiStep` for a player: peaceful regeneration, the fall-distance resets, the contact pass,
/// freezing, pushing, then `refreshDirtyAttributes`.
fn ai_step(
    state: &mut LivingState,
    body: &mut PlayerBody,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
    equipment: &[ItemStack],
    report: &mut TickReport,
) {
    let (difficulty, natural_regeneration) = {
        let context = ctx.world().context_ref();
        (
            context.environment.difficulty,
            context.rules.natural_health_regeneration,
        )
    };
    if difficulty == 0 && natural_regeneration {
        report.steps.push(TickStep::PeacefulRegeneration);
        if state.health > 0.0 && state.health < max_health(state) && body.tick_count % 20 == 0 {
            damage::heal(state, ctx, 1.0);
        }
        if state.food.saturation < 20.0 && body.tick_count % 20 == 0 {
            state.food.saturation += 1.0;
        }
        if state.food.food_level < super::food::MAX_FOOD && body.tick_count % 10 == 0 {
            state.food.food_level += 1;
        }
    }
    report.steps.push(TickStep::FallResets);
    let has = |name: &str| effect_id(name).is_some_and(|effect| state.effects.has(effect));
    if input.flying
        || has("minecraft:levitation")
        || (has("minecraft:slow_falling") && body.motion.y <= 0.0)
    {
        state.fall_distance = 0.0;
    }
    // The contact pass over the moves of the tick (D11: the standing position counts).
    report.steps.push(TickStep::BlockEffects);
    let movements = if input.movements.is_empty() {
        vec![(input.feet, input.feet)]
    } else {
        input.movements.clone()
    };
    let movements: Vec<Movement> = movements
        .into_iter()
        .map(|(from, to)| Movement {
            from,
            to,
            delta: None,
        })
        .collect();
    let mut contact = contact_body(state, body, ctx, input, equipment);
    contact.old_pos = movements.first().map_or(input.feet, |m| m.from);
    inside::apply_effects_to_body(
        &mut TickHost {
            state: &mut *state,
            ctx: &mut *ctx,
            report: &mut *report,
        },
        &mut contact,
        &movements,
        true,
    );
    read_back(state, body, &contact);
    report.portals.append(&mut contact.portals);
    for (name, duration) in std::mem::take(&mut contact.added_effects) {
        if let Some(effect) = effect_id(name) {
            super::effects::add_effect(state, ctx, MobEffectInstance::new(effect, duration, 0));
        }
    }
    report.steps.push(TickStep::Freezing);
    if !state.is_dead_or_dying() {
        tick_freezing(state, body, ctx, input, equipment, report);
    }
    report.steps.push(TickStep::Pushing);
    if input.game_mode != GameMode::Spectator {
        report.pushes = push_entities(input.feet, &input.bounding_box, &input.others);
    }
    report.steps.push(TickStep::DirtyAttributes);
    refresh_dirty_attributes(state, ctx);
}

/// The contact host of the player tick: a block's hurt runs the damage pipeline at once and
/// is recorded in the report.
struct TickHost<'a> {
    state: &'a mut LivingState,
    ctx: &'a mut dyn LivingCtx,
    report: &'a mut TickReport,
}

impl ContactHost for TickHost<'_> {
    fn world(&mut self) -> &mut dyn BlockWorld {
        self.ctx.world()
    }

    fn hurt(&mut self, body: &mut ContactBody, source: &DamageSource, amount: f32) -> bool {
        // The pipeline sees the body's current fire and frozen ticks.
        self.state.fire_ticks = body.remaining_fire_ticks;
        self.state.ticks_frozen = body.ticks_frozen;
        let outcome = damage::hurt(self.state, self.ctx, source, amount);
        self.report.hurts.push(TickHurt {
            kind: source.kind.clone(),
            amount,
            hurt: outcome.hurt,
        });
        if self.state.is_dead_or_dying() {
            body.alive = false;
        }
        outcome.hurt
    }

    fn is_invulnerable_to(&mut self, _: &ContactBody, source: &DamageSource) -> bool {
        damage::is_invulnerable_to(self.state, self.ctx, source, None)
    }
}

/// The player as CF's contact and fluid passes see it: the level's facts (box, eyes, ground,
/// sneaking) with the living state's fire, frozen and fall values and the body's memory.
fn contact_body(
    state: &LivingState,
    body: &PlayerBody,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
    equipment: &[ItemStack],
) -> ContactBody {
    let id = ctx.entity_id();
    let facts = ctx
        .world()
        .players()
        .iter()
        .find(|p| p.entity_id == id)
        .copied();
    let mut contact = facts.as_ref().map_or_else(
        || ContactBody {
            entity: EntityRef::Player(id),
            width: 0.6,
            height: 1.8,
            eye_height: 1.62,
            living: true,
            ..ContactBody::default()
        },
        ContactBody::of_player,
    );
    let has = |name: &str| effect_id(name).is_some_and(|effect| state.effects.has(effect));
    contact.pos = input.feet;
    contact.old_pos = input.feet;
    // A player is client-authoritative: its `getKnownMovement`, not its position change.
    contact.known_movement = Some(ctx.known_movement());
    contact.motion = body.motion;
    contact.fall_distance = state.fall_distance;
    contact.touched_water = state.touched_water;
    contact.remaining_fire_ticks = state.fire_ticks;
    contact.fire_capped = ctx.abilities().invulnerable;
    contact.ticks_frozen = state.ticks_frozen;
    contact.in_powder_snow = body.is_in_powder_snow;
    contact.stuck_speed_multiplier = body.stuck_speed;
    contact.in_water = body.was_touching_water;
    contact.fluid_heights = body.fluid_heights;
    contact.alive = !state.is_dead_or_dying();
    contact.sleeping = ctx.is_sleeping();
    contact.no_physics = input.game_mode == GameMode::Spectator;
    contact.can_freeze = can_freeze(input.game_mode, equipment);
    contact.weaving = has("minecraft:weaving");
    contact.pushed_by_fluid = !input.flying;
    contact.burning_time = state.attributes.value("minecraft:burning_time");
    contact.extinguish_sound_cooldown = body.extinguish_sound_cooldown;
    contact.tick_count = body.tick_count;
    contact
}

/// Reads back what the contact and fluid passes changed.
fn read_back(state: &mut LivingState, body: &mut PlayerBody, contact: &ContactBody) {
    state.fire_ticks = contact.remaining_fire_ticks;
    state.ticks_frozen = contact.ticks_frozen;
    state.fall_distance = contact.fall_distance;
    state.touched_water = contact.touched_water;
    body.motion = contact.motion;
    body.is_in_powder_snow = contact.in_powder_snow;
    body.stuck_speed = contact.stuck_speed_multiplier;
    body.was_touching_water = contact.in_water;
    body.fluid_heights = contact.fluid_heights;
    body.extinguish_sound_cooldown = contact.extinguish_sound_cooldown;
    body.fluid_heights = contact.fluid_heights;
}

/// Runs the damage pipeline for an environmental hurt and records it.
fn hurt(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    report: &mut TickReport,
    kind: &str,
    amount: f32,
) -> bool {
    let outcome = damage::hurt(state, ctx, &DamageSource::of(kind), amount);
    report.hurts.push(TickHurt {
        kind: kind.to_owned(),
        amount,
        hurt: outcome.hurt,
    });
    outcome.hurt
}

/// `getMaxHealth`.
pub fn max_health(state: &LivingState) -> f32 {
    state.max_health()
}

/// `refreshDirtyAttributes`: a lower maximum health clamps the health, a lower maximum
/// absorption the absorption (the attribute map's changed set).
fn refresh_dirty_attributes(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    for name in state.attributes.take_changed() {
        if name == names::MAX_HEALTH {
            if state.health > max_health(state) {
                damage::set_health(state, ctx, max_health(state));
            }
        } else if name == names::MAX_ABSORPTION {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "vanilla narrows the attribute value to a float"
            )]
            let max = state.attributes.value(names::MAX_ABSORPTION) as f32;
            if state.absorption > max {
                state.absorption = max.max(0.0);
            }
        }
    }
}

/// Air and drowning (`LivingEntity.baseTick`): with the eyes in water (not a bubble column)
/// and no water breathing (nor the abilities' invulnerability) the air drops by one per tick,
/// `oxygen_bonus` skipping some; at −20 the air becomes 0, entity event 67 and `drown` 2.0.
/// Otherwise it recovers 4 per tick.
fn tick_air(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
    report: &mut TickReport,
) {
    let eye_state = ctx.world().state(block_containing(input.eyes));
    let bubble_column = plank_data::blocks::block_of_state(eye_state)
        .is_some_and(|block| block.name == "minecraft:bubble_column");
    if input.eyes_in_water && !bubble_column {
        let breathes = super::effects::behaviour::has_water_breathing(&state.effects);
        if !breathes && !ctx.abilities().invulnerable {
            state.air = decrease_air_supply(state, ctx, state.air);
            if state.air == -20 {
                state.air = 0;
                ctx.events().push(LivingEvent::EntityEvent(67));
                hurt(state, ctx, report, "minecraft:drown", 2.0);
            }
        } else if state.air < state.max_air
            && super::effects::behaviour::should_refill_air_supply(&state.effects)
        {
            state.air = (state.air + 4).min(state.max_air);
        }
        let id = ctx.entity_id();
        let world = ctx.world();
        report.leaves_vehicle = world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .and_then(|player| player.vehicle)
            .is_some_and(|vehicle| mount::dismounts_underwater(world.as_dyn(), vehicle));
    } else if state.air < state.max_air {
        state.air = (state.air + 4).min(state.max_air);
    }
}

/// `decreaseAirSupply`: `oxygen_bonus` (Respiration) skips the decrement when
/// `nextInt(bonus + 1) > 0` on the entity random.
fn decrease_air_supply(state: &mut LivingState, ctx: &mut dyn LivingCtx, air: i32) -> i32 {
    // `getAttribute` creates the instance, which the player then keeps.
    state.attributes.touch("minecraft:oxygen_bonus");
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's `(int)` of the attribute value"
    )]
    let bonus = state.attributes.value("minecraft:oxygen_bonus") as i32;
    if bonus > 0 && ctx.world().context().entity_random.next_int(bonus + 1) > 0 {
        air
    } else {
        air - 1
    }
}

/// Freezing (`LivingEntity.aiStep`; the +1 per tick in powder snow up to 140 comes from the
/// contact pass): −2 frozen ticks per tick outside; the powder-snow slowdown on movement speed (removed,
/// then added again while frozen above a non-air block); `freeze` 1.0 every 40 ticks when fully
/// frozen.
fn tick_freezing(
    state: &mut LivingState,
    body: &mut PlayerBody,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
    equipment: &[ItemStack],
    report: &mut TickReport,
) {
    // 26.4 `Entity.canFreeze` also refuses an entity on fire (26.3 had no such rule).
    let on_fire =
        is_on_fire(state) && plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    let can_freeze = can_freeze(input.game_mode, equipment) && !on_fire;
    let has_freezing = plank_data::effects::mob_effect_id("minecraft:freezing")
        .is_some_and(|id| state.effects.has(u32::from(id)));
    // The +1 per tick in powder snow is the contact pass's freeze effect (CF); the freezing
    // effect adds its own tick. Outside both (or unable to freeze) the frozen ticks melt by 2.
    if !(can_freeze && (body.is_in_powder_snow || has_freezing)) {
        state.ticks_frozen = (state.ticks_frozen - 2).max(0);
    }
    // `updateFrozenEffectMovementSpeedPenalty`: the penalty is updated in place. 26.4 needs
    // no supporting block; 26.3 adds it only above a non-air block.
    let below = ctx.world().state(block_containing(Vec3::new(
        input.feet.x,
        input.feet.y - 0.2,
        input.feet.z,
    )));
    state
        .attributes
        .remove_modifier(names::MOVEMENT_SPEED, POWDER_SNOW_MODIFIER_ID);
    if applies_frozen_speed_penalty(plank_data::blocks::is_air(below), state.ticks_frozen) {
        state.attributes.add_modifier(
            names::MOVEMENT_SPEED,
            powder_snow_modifier(state.ticks_frozen),
            false,
        );
    }
    if body.tick_count % 40 == 0 && is_fully_frozen(state) && can_freeze {
        // The freezing effect hurts for half again as much.
        hurt(
            state,
            ctx,
            report,
            "minecraft:freeze",
            if has_freezing { 1.5 } else { 1.0 },
        );
    }
}

/// Whether the frozen speed penalty is (re)added: while frozen, in 26.4 whatever the support
/// block; in 26.3 only above a non-air block (`getBlockStateOnLegacy().isAir()` gate).
fn applies_frozen_speed_penalty(below_air: bool, ticks_frozen: i32) -> bool {
    let blocked = below_air && plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    !blocked && ticks_frozen > 0
}

/// The powder-snow slowdown for `ticks_frozen`: `−0.05 × percent frozen` (a float), `add_value`.
pub fn powder_snow_modifier(ticks_frozen: i32) -> AttributeModifier {
    #[allow(clippy::cast_precision_loss, reason = "tick counts up to 140")]
    let percent =
        ticks_frozen.min(TICKS_REQUIRED_TO_FREEZE) as f32 / TICKS_REQUIRED_TO_FREEZE as f32;
    AttributeModifier::new(
        POWDER_SNOW_MODIFIER_ID,
        f64::from(-0.05_f32 * percent),
        Operation::AddValue,
    )
}

/// `canFreeze`: not a spectator and no piece of `#freeze_immune_wearables` worn.
fn can_freeze(game_mode: GameMode, equipment: &[ItemStack]) -> bool {
    if game_mode == GameMode::Spectator {
        return false;
    }
    let Some(tag) =
        plank_data::tags::registry_tag("minecraft:item", "minecraft:freeze_immune_wearables")
    else {
        return true;
    };
    !EQUIPMENT_ORDER
        .iter()
        .zip(equipment)
        .filter(|(slot, _)| {
            matches!(
                slot,
                EquipmentSlot::Head
                    | EquipmentSlot::Chest
                    | EquipmentSlot::Legs
                    | EquipmentSlot::Feet
            )
        })
        .any(|(_, stack)| !stack.is_empty() && tag.contains(u32::from(stack.item().raw())))
}

/// The border damage of `LivingEntity.baseTick` for a player: when the box is not inside the
/// level's border, the distance to the border plus the safe zone is negative, and the damage
/// per block is positive, `max(1, floor(-distance * damagePerBlock))`.
pub fn border_damage(border_world: &dyn BlockWorld, feet: Vec3, aabb: &Aabb) -> Option<f32> {
    let border = border_world.world_border();
    if border.is_within_bounds_box(aabb) {
        return None;
    }
    let distance = border.distance_to_border(feet.x, feet.z) + border.safe_zone();
    if distance >= 0.0 {
        return None;
    }
    let damage_per_block = border.damage_per_block();
    if damage_per_block <= 0.0 {
        return None;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor saturates like the cast"
    )]
    let amount = (-distance * damage_per_block).floor() as i32;
    let damage = amount.max(1);
    #[allow(clippy::cast_precision_loss, reason = "the damage is a small int")]
    Some(damage as f32)
}

/// `Entity.isInWall`: a box 0.8 × `width` wide and 1e-6 high around the eyes intersects
/// the collision shape of a suffocating, non-air block.
pub fn is_in_wall(world: &dyn BlockWorld, eyes: Vec3, width: f64) -> bool {
    let half = width * 0.8 / 2.0;
    let half_y = 1.0E-6 / 2.0;
    let aabb: Aabb = [
        eyes.x - half,
        eyes.y - half_y,
        eyes.z - half,
        eyes.x + half,
        eyes.y + half_y,
        eyes.z + half,
    ];
    let [x0, y0, z0] = [aabb[0], aabb[1], aabb[2]].map(floor);
    let [x1, y1, z1] = [aabb[3], aabb[4], aabb[5]].map(floor);
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                let state = world.state(BlockPos::new(x, y, z));
                if plank_data::blocks::is_air(state) {
                    continue;
                }
                let Some(physics) = plank_data::physics::state(state) else {
                    continue;
                };
                if !physics.suffocating {
                    continue;
                }
                let offset = [f64::from(x), f64::from(y), f64::from(z)];
                let hit = physics.collision_shape().iter().any(|shape| {
                    let moved = [
                        shape[0] + offset[0],
                        shape[1] + offset[1],
                        shape[2] + offset[2],
                        shape[3] + offset[0],
                        shape[4] + offset[1],
                        shape[5] + offset[2],
                    ];
                    intersects(&moved, &aabb)
                });
                if hit {
                    return true;
                }
            }
        }
    }
    false
}

/// `pushEntities` for a player: every other player whose box intersects this one (in the
/// given order) up to Paper's 8 collisions; each gets `Entity.push`'s share. Players take no
/// cramming damage (Paper), so the cramming rule never draws.
pub fn push_entities(feet: Vec3, aabb: &Aabb, others: &[(i32, Aabb)]) -> Vec<(i32, Vec3)> {
    others
        .iter()
        .filter(|(_, other)| intersects(aabb, other))
        .take(MAX_ENTITY_COLLISIONS)
        .filter_map(|(id, other)| {
            let centre = Vec3::new(
                f64::midpoint(other[0], other[3]),
                other[1],
                f64::midpoint(other[2], other[5]),
            );
            push_share(feet, centre).map(|push| (*id, push))
        })
        .collect()
}

/// `Entity.push(Entity)`: the motion the other entity at `other` gets from the one at `this`
/// (`None` when they are closer than 0.01 on both axes).
pub fn push_share(this: Vec3, other: Vec3) -> Option<Vec3> {
    let mut dx = other.x - this.x;
    let mut dz = other.z - this.z;
    let mut distance = dx.abs().max(dz.abs());
    if distance < f64::from(0.01_f32) {
        return None;
    }
    distance = distance.sqrt();
    dx /= distance;
    dz /= distance;
    let scale = (1.0 / distance).min(1.0);
    dx *= scale;
    dz *= scale;
    dx *= f64::from(0.05_f32);
    dz *= f64::from(0.05_f32);
    Some(Vec3::new(dx, 0.0, dz))
}

fn intersects(a: &Aabb, b: &Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// `Player.turtleHelmetTick`: a turtle helmet with the eyes out of water gives water
/// breathing for 200 ticks (no particles, icon shown).
fn turtle_helmet(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
    equipment: &[ItemStack],
) {
    let head = EQUIPMENT_ORDER
        .iter()
        .position(|slot| *slot == EquipmentSlot::Head)
        .and_then(|index| equipment.get(index));
    let turtle = plank_items::registry::id_of("minecraft:item", "minecraft:turtle_helmet");
    let wears = head.is_some_and(|stack| {
        !stack.is_empty() && turtle.is_some_and(|id| u32::from(stack.item().raw()) == id)
    });
    if !wears || input.eyes_in_water {
        return;
    }
    let Some(effect) = effect_id("minecraft:water_breathing") else {
        return;
    };
    let instance = MobEffectInstance {
        visible: false,
        ..MobEffectInstance::new(effect, 200, 0)
    };
    if state.effects.add(instance) {
        ctx.events().push(LivingEvent::EffectUpdated {
            effect,
            source: None,
        });
    }
}

/// Applies what the location and tick enchantment effects asked: modifiers, fire and hurts at
/// once; item damage through the report; sounds as world events.
fn apply_outcomes(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    outcomes: Vec<EnchantOutcome>,
    report: &mut TickReport,
) {
    for outcome in outcomes {
        match outcome {
            EnchantOutcome::AddModifier {
                attribute,
                modifier,
            } => state.attributes.add_modifier(&attribute, modifier, false),
            EnchantOutcome::RemoveModifier {
                attribute,
                modifier,
            } => {
                state.attributes.remove_modifier(&attribute, &modifier.id);
            }
            EnchantOutcome::Ignite { seconds } => {
                let invulnerable = ctx.abilities().invulnerable;
                #[allow(clippy::cast_possible_truncation, reason = "vanilla's `(int)`")]
                ignite_for_ticks(state, (seconds * 20.0) as i32, invulnerable);
            }
            EnchantOutcome::Damage { kind, amount } => {
                hurt(state, ctx, report, &kind, amount);
            }
            EnchantOutcome::ItemDamage { slot, amount } => report.item_damage.push((slot, amount)),
            EnchantOutcome::MobEffect {
                effect,
                duration,
                amplifier,
            } => {
                super::effects::add_effect(
                    state,
                    ctx,
                    super::effects::MobEffectInstance::new(effect, duration, amplifier),
                );
            }
            EnchantOutcome::Particles {
                particle,
                pos,
                velocity,
                speed,
            } => {
                crate::enchant::location::push_particles(
                    ctx.world(),
                    particle,
                    pos,
                    velocity,
                    speed,
                );
            }
            EnchantOutcome::Sound {
                sound,
                pos,
                volume,
                pitch,
            } => {
                if let Some(id) = plank_items::registry::id_of("minecraft:sound_event", &sound) {
                    ctx.world().context().events.push(WorldEvent::Sound {
                        sound: id,
                        source: SoundSource::Players,
                        pos: [pos.x, pos.y, pos.z],
                        volume,
                        pitch,
                        except: None,
                    });
                }
            }
        }
    }
}

/// `LivingEntity.detectEquipmentUpdates`' location part (`collectEquipmentChanges`): every
/// slot whose stack differs from the one last applied stops the old stack's active
/// location-based effects (their modifiers leave), and a new non-empty, unbroken stack
/// runs its location effects at once. The item's own attribute modifiers are swapped by
/// the application's equipment update; these outcomes carry only the location effects'.
fn detect_equipment_changes(
    state: &mut LivingState,
    body: &mut PlayerBody,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
    equipment: &[ItemStack],
    report: &mut TickReport,
) {
    if body.applied_equipment.len() != equipment.len() {
        body.applied_equipment
            .resize(equipment.len(), ItemStack::EMPTY);
    }
    let changed: Vec<usize> = (0..equipment.len())
        .filter(|&i| equipment[i] != body.applied_equipment[i])
        .collect();
    if changed.is_empty() {
        return;
    }
    let id = ctx.entity_id();
    let known_movement = ctx.known_movement();
    let Some(facts) = enchant_facts(
        ctx.world(),
        id,
        state,
        body,
        input,
        equipment,
        known_movement,
    ) else {
        return;
    };
    for index in changed {
        let slot = EQUIPMENT_ORDER[index];
        let old = body.applied_equipment[index].clone();
        if !old.is_empty() {
            let stopped = stop_location_based_effects(slot, &old, &mut body.location);
            apply_outcomes(state, ctx, stopped, report);
        }
        let new = &equipment[index];
        if !new.is_empty() && !crate::attribute::equipment::is_broken(new) {
            let mut location = std::mem::take(&mut body.location);
            let outcomes = with_entity_random(ctx.world(), |world, random| {
                with_level_random(world, |world, level_random| {
                    run_location_changed_slot(
                        world,
                        &facts,
                        slot,
                        equipment,
                        &mut location,
                        level_random,
                        random,
                    )
                })
            });
            body.location = location;
            apply_outcomes(state, ctx, outcomes, report);
        }
        body.applied_equipment[index] = equipment[index].clone();
    }
}

/// The location part of a `detectEquipmentUpdates` that runs outside the living tick (after
/// a player's action, or once another part of the server changed a slot). Returns the item
/// damage the new stacks' effects asked for. The caller wears the equipment and records the
/// worn stacks in [`PlayerBody::applied_equipment`]: the official server runs the effects
/// on the stack it records afterwards, so that wear is no further change.
pub fn equipment_location_effects(
    state: &mut LivingState,
    body: &mut PlayerBody,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
    equipment: &[ItemStack],
) -> Vec<(EquipmentSlot, i32)> {
    let mut report = TickReport::default();
    detect_equipment_changes(state, body, ctx, input, equipment, &mut report);
    report.item_damage
}

/// `LivingEntity.checkFallDamage`'s `onChangedBlock` for a player landing: the
/// location-based enchantment effects rerun in the landing block, even when the
/// player never left it. Returns the item damage the effects asked for (the caller
/// wears the equipment, as after a tick).
pub fn landing_location_effects(
    state: &mut LivingState,
    body: &mut PlayerBody,
    ctx: &mut dyn LivingCtx,
    input: &TickInput,
    equipment: &[ItemStack],
) -> Vec<(EquipmentSlot, i32)> {
    let known_movement = ctx.known_movement();
    let id = ctx.entity_id();
    let Some(facts) = enchant_facts(
        ctx.world(),
        id,
        state,
        body,
        input,
        equipment,
        known_movement,
    ) else {
        return Vec::new();
    };
    let mut location = std::mem::take(&mut body.location);
    let outcomes = with_entity_random(ctx.world(), |world, random| {
        with_level_random(world, |world, level_random| {
            run_location_changed(
                world,
                &facts,
                equipment,
                &mut location,
                level_random,
                random,
            )
        })
    });
    body.location = location;
    let mut report = TickReport::default();
    apply_outcomes(state, ctx, outcomes, &mut report);
    report.item_damage
}

/// The enchantment facts of the player: the world's facts with the body's values and
/// the known movement the context carries (`getKnownMovement`: a player's last
/// accepted move delta, which Soul Speed's tick effects read).
fn enchant_facts(
    world: &mut dyn BlockWorld,
    id: i32,
    state: &LivingState,
    body: &PlayerBody,
    input: &TickInput,
    equipment: &[ItemStack],
    known_movement: Vec3,
) -> Option<EntityFacts> {
    let mut facts = facts_from_world(world.as_dyn(), EntityRef::Player(id))?;
    facts.known_movement = known_movement;
    facts.pos = input.feet;
    facts.on_fire = is_on_fire(state);
    facts.in_water = input.in_water;
    facts.fall_distance = state.fall_distance;
    facts.tick_count = body.tick_count;
    facts.equipment = EQUIPMENT_ORDER
        .iter()
        .copied()
        .zip(equipment.iter().cloned())
        .collect();
    Some(facts)
}

/// Runs `body` with the level's entity random taken out of the world.
fn with_entity_random<T>(
    world: &mut dyn BlockWorld,
    body: impl FnOnce(&mut dyn BlockWorld, &mut JavaRandom) -> T,
) -> T {
    let mut random = std::mem::replace(&mut world.context().entity_random, JavaRandom::new(0));
    let out = body(world, &mut random);
    world.context().entity_random = random;
    out
}

/// `minecraft:mob_effect` registry id of `name`.
fn effect_id(name: &str) -> Option<u32> {
    plank_items::registry::id_of("minecraft:mob_effect", name)
}

/// `BlockPos.containing`.
pub fn block_containing(pos: Vec3) -> BlockPos {
    BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z))
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "positions are clamped to the world"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

// =============================================================================================
// Falls and movement exhaustion (D25)
// =============================================================================================

/// What `checkFallDamage` decided for one accepted move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FallCheck {
    /// No landing: the new fall distance.
    Falling(f64),
    /// Landed after a fall of this distance: the supporting block's `fall_on` runs, then the
    /// distance resets.
    Landed(f64),
}

/// `Entity.checkFallDamage(y, onGround)` for the client's move: out of water a downward
/// `delta_y` adds to the distance — the landing move's own delta included (S13) — then a
/// landing with a positive distance asks for `fall_on`. Water, flying, slow falling
/// and levitation reset the distance (`reset`). 26.3 subtracts the movement as a float
/// (`fallDistance -= (float) ya`); 26.4 subtracts the double itself.
pub fn check_fall(
    distance: f64,
    delta_y: f64,
    on_ground: bool,
    in_water: bool,
    reset: bool,
    fall_multiplier: f32,
) -> FallCheck {
    if in_water || reset {
        return FallCheck::Falling(0.0);
    }
    let mut distance = distance;
    if delta_y < 0.0 {
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            distance -= delta_y;
        } else {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "26.3 subtracts the movement as a float"
            )]
            let fallen = delta_y as f32;
            distance -= f64::from(fallen);
        }
    }
    // 26.4 `updateFallDistanceAndCheckFallDamage`: the multiplier of the fluids touched
    // while moving (0 for water, 1 otherwise here).
    distance *= f64::from(fall_multiplier);
    if on_ground {
        if distance > 0.0 {
            FallCheck::Landed(distance)
        } else {
            FallCheck::Falling(0.0)
        }
    } else {
        FallCheck::Falling(distance)
    }
}

/// `LivingEntity.calculateFallDamage`: `floor((distance + 1e-6 − safe_fall_distance) × multiplier ×
/// fall_damage_multiplier)` (S13: 23.5 onto stone is 20), 0 at or below the safe distance.
pub fn fall_damage(fall: &FallDamage, safe_fall_distance: f64, attribute_multiplier: f64) -> i32 {
    if !fall.called {
        return 0;
    }
    // `calculateFallPower`: a 1e-6 epsilon, so a 4-block fall that sums to 3.9999999 still hurts.
    let over = fall.distance + 1.0E-6 - safe_fall_distance;
    if over <= 0.0 {
        return 0;
    }
    let damage = over * f64::from(fall.multiplier) * attribute_multiplier;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's `Mth.floor` of a bounded value"
    )]
    let floored = damage.floor() as i32;
    floored.max(0)
}

/// `Player.causeFallDamage` and `LivingEntity.causeFallDamage` for a player landing with
/// `fall` at `feet_y`: `mayfly` takes nothing at all, a fall from 2.0 adds the fall
/// statistic, the impulse context caps the fall (a wind charge or a mace), and a calculated
/// damage above 0 hurts first; only a hurt that went through resets the impulse and plays
/// the fall sound and the block's fall sound to the other players (the order Paper sends,
/// measured against it; the `fall_damage` rule, creative and Feather Falling are the
/// pipeline's). Returns the damage asked (0: nothing was asked) and whether the hurt went
/// through.
pub fn cause_player_fall(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    fall: &mut FallDamage,
    feet_y: f64,
) -> (i32, bool) {
    // A `fallOn` that called nothing (sneaking on slime, powder snow): no statistic,
    // no impulse cap or reset, no hurt.
    if !fall.called {
        return (0, false);
    }
    if ctx.abilities().may_fly {
        return (0, false);
    }
    if fall.distance >= 2.0 {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a bounded fall in centimetres"
        )]
        let centimetres = (fall.distance * 100.0).round() as i32;
        let entity_id = ctx.entity_id();
        ctx.world().context().award.award_stat(
            entity_id,
            crate::award::stat::FALL_ONE_CM,
            centimetres,
        );
    }
    if state.impulse.impact.is_some() {
        fall.distance = state.impulse.effective_fall(fall.distance, feet_y);
        state.impulse.on_landing(feet_y);
    }
    let safe = state.attributes.value(names::SAFE_FALL_DISTANCE);
    let multiplier = state.attributes.value(names::FALL_DAMAGE_MULTIPLIER);
    let damage = fall_damage(fall, safe, multiplier);
    if damage <= 0 {
        return (0, false);
    }
    #[allow(clippy::cast_precision_loss, reason = "small damage values")]
    let outcome = damage::hurt(state, ctx, &DamageSource::of(fall.kind), damage as f32);
    if !outcome.hurt {
        return (damage, false);
    }
    state.impulse.reset();
    let pos = ctx.position();
    if !super::mutes_own_sound(ctx.is_silent())
        && let Some(sound) = crate::blocks::sign::sound_id(fall_sound(damage))
    {
        ctx.events().push(LivingEvent::OthersSound {
            sound,
            source: SoundSource::Players,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except_self: true,
        });
    }
    let below = block_containing(Vec3::new(pos.x, pos.y - f64::from(0.2_f32), pos.z));
    let block = ctx.world().state(below);
    if !plank_data::blocks::is_air(block)
        && !ctx.is_silent()
        && let Some(physics) = plank_data::physics::state(block)
    {
        let sound_type = physics.sound_type();
        // 26.4's block sound sets have optional events: a missing fall event plays nothing.
        if let Some(sound) = sound_type.fall_event() {
            ctx.events().push(LivingEvent::OthersSound {
                sound,
                source: SoundSource::Players,
                pos,
                volume: sound_type.volume * 0.5,
                pitch: sound_type.pitch * 0.75,
                except_self: true,
            });
        }
    }
    (damage, true)
}

/// The landing dust of `LivingEntity.checkFallDamage`: `(block state, position, count)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LandingDust {
    /// The particle option's block state.
    pub block: u16,
    /// Where the burst starts (pulled to the landing block's border when it is a neighbour).
    pub pos: Vec3,
    /// How many particles.
    pub count: i32,
}

/// `LivingEntity.checkFallDamage`'s block particles: when the fall power
/// `floor(distance + 1e-6 − safe_fall_distance)` is above 0 and the landing block is not air,
/// `150 × min(0.2 + power / 15, 2.5)` particles of the block at the feet (or at the border of
/// the landing block when it is a neighbour), with zero spread and speed 0.15.
pub fn landing_dust(
    distance: f64,
    safe_fall_distance: f64,
    block: u16,
    feet: Vec3,
    pos: BlockPos,
) -> Option<LandingDust> {
    let excess = (distance + 1.0E-6 - safe_fall_distance).floor().max(0.0);
    if excess <= 0.0 || plank_data::blocks::is_air(block) {
        return None;
    }
    let density = (f64::from(0.2_f32) + excess / 15.0).min(2.5);
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's `(int)`")]
    let count = (150.0 * density) as i32;
    #[allow(clippy::cast_possible_truncation, reason = "Java's floor to int")]
    let feet_block = (feet.x.floor() as i32, feet.z.floor() as i32);
    let (x, z) = if (pos.x, pos.z) == feet_block {
        (feet.x, feet.z)
    } else {
        // Over a neighbour of the landing block: push the burst out to that block's border.
        let offset_x = feet.x - f64::from(pos.x) - 0.5;
        let offset_z = feet.z - f64::from(pos.z) - 0.5;
        let reach = offset_x.abs().max(offset_z.abs());
        (
            f64::from(pos.x) + 0.5 + offset_x / reach * 0.5,
            f64::from(pos.z) + 0.5 + offset_z / reach * 0.5,
        )
    };
    Some(LandingDust {
        block,
        pos: Vec3::new(x, feet.y, z),
        count,
    })
}

/// Queues a landing's dust in the level's outbox (`ServerLevel.sendParticles`: the players
/// within 32 blocks, with no limiter override).
pub fn queue_landing_dust(world: &mut dyn BlockWorld, dust: &LandingDust) {
    world.context().events.push(WorldEvent::Particles {
        particle: crate::world::events::Particle::Block(dust.block),
        override_limiter: false,
        always_show: false,
        pos: [dust.pos.x, dust.pos.y, dust.pos.z],
        dist: [0.0; 3],
        max_speed: [0.15; 3],
        count: dust.count,
    });
}

/// The fall sound of a landing that hurt (`getFallDamageSound`): `entity.player.small_fall`
/// up to 4 damage, `entity.player.big_fall` above.
pub fn fall_sound(damage: i32) -> &'static str {
    if damage > 4 {
        "minecraft:entity.player.big_fall"
    } else {
        "minecraft:entity.player.small_fall"
    }
}

/// How a player moved for the movement statistics (`checkMovementStatistics`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent movement states"
)]
pub struct MoveKind {
    /// Swimming (the swimming pose).
    pub swimming: bool,
    /// The eyes are in water.
    pub eyes_in_water: bool,
    /// The box touches water.
    pub in_water: bool,
    /// On a climbable block (`onClimbable`): only the climb statistic, no exhaustion.
    pub climbable: bool,
    /// On the ground.
    pub on_ground: bool,
    /// Sprinting.
    pub sprinting: bool,
    /// Flying.
    pub flying: bool,
    /// Riding a vehicle (the riding statistics replace these).
    pub passenger: bool,
    /// The crouching pose.
    pub crouching: bool,
    /// Standing on a climbable block.
    pub on_climbable: bool,
    /// Gliding with an elytra.
    pub fall_flying: bool,
}

/// One movement statistic of an accepted move (`ServerPlayer.checkMovementStatistics`):
/// the custom stat id and its amount in centimetres. The order is the official one:
/// swimming, under water, on water, climbing (upwards only), on the ground (sprinting,
/// crouching, walking), gliding, flying above 25 cm.
pub fn movement_stat(delta: Vec3, kind: MoveKind) -> Option<(&'static str, i32)> {
    use crate::award::stat;

    if kind.passenger || (delta.x == 0.0 && delta.y == 0.0 && delta.z == 0.0) {
        return None;
    }
    let full = centimetres((delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt());
    let lateral = centimetres((delta.x * delta.x + delta.z * delta.z).sqrt());
    if kind.swimming {
        return (full > 0).then_some((stat::SWIM_ONE_CM, full));
    }
    if kind.eyes_in_water {
        return (full > 0).then_some((stat::WALK_UNDER_WATER_ONE_CM, full));
    }
    if kind.in_water {
        return (lateral > 0).then_some((stat::WALK_ON_WATER_ONE_CM, lateral));
    }
    if kind.on_climbable {
        return (delta.y > 0.0).then(|| (stat::CLIMB_ONE_CM, centimetres(delta.y)));
    }
    if kind.on_ground {
        if lateral == 0 {
            return None;
        }
        let stat = if kind.sprinting {
            stat::SPRINT_ONE_CM
        } else if kind.crouching {
            stat::CROUCH_ONE_CM
        } else {
            stat::WALK_ONE_CM
        };
        return Some((stat, lateral));
    }
    if kind.fall_flying {
        return Some((stat::AVIATE_ONE_CM, full));
    }
    (lateral > 25).then_some((stat::FLY_ONE_CM, lateral))
}

/// A distance in whole centimetres (`Math.round(d * 100)`).
fn centimetres(d: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation, reason = "Math.round to an int")]
    let rounded = (d * 100.0).round() as i32;
    rounded
}

/// One riding statistic of a passenger's move (`ServerPlayer.checkRidingStatistics`): the
/// custom stat id of the vehicle kind and the distance in centimetres.
pub fn riding_stat(vehicle_type: &str, delta: Vec3) -> Option<(&'static str, i32)> {
    use crate::award::stat;

    if delta.x == 0.0 && delta.y == 0.0 && delta.z == 0.0 {
        return None;
    }
    let distance = centimetres((delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt());
    let name = vehicle_type
        .strip_prefix("minecraft:")
        .unwrap_or(vehicle_type);
    let stat = if name.ends_with("minecart") {
        stat::MINECART_ONE_CM
    } else if name.ends_with("boat") || name.ends_with("raft") {
        stat::BOAT_ONE_CM
    } else {
        match name {
            "pig" => stat::PIG_ONE_CM,
            "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" => stat::HORSE_ONE_CM,
            "strider" => stat::STRIDER_ONE_CM,
            "happy_ghast" => stat::HAPPY_GHAST_ONE_CM,
            "nautilus" | "zombie_nautilus" => stat::NAUTILUS_ONE_CM,
            _ => return None,
        }
    };
    Some((stat, distance))
}

/// Movement exhaustion per accepted move (`ServerPlayer.checkMovementStatistics`, the
/// distance rounded to whole centimetres), in its branch order: swimming and under water
/// 0.01 per metre of the whole move, walking in water 0.01 per metre laterally, on a
/// climbable nothing (only the climb statistic), sprinting on the ground 0.1 per metre
/// laterally; nothing else (walking, flying, falling).
pub fn movement_exhaustion(delta: Vec3, kind: MoveKind) -> f32 {
    let full = (delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt();
    let lateral = (delta.x * delta.x + delta.z * delta.z).sqrt();
    let (per_cm, cm) = if kind.swimming || kind.eyes_in_water {
        (0.01, centimetres(full))
    } else if kind.in_water {
        (0.01, centimetres(lateral))
    } else if kind.climbable || kind.flying {
        (0.0, 0)
    } else if kind.on_ground && kind.sprinting {
        (0.1, centimetres(lateral))
    } else {
        (0.0, 0)
    };
    if cm > 0 {
        #[allow(clippy::cast_precision_loss, reason = "small distances")]
        let cm = cm as f32;
        per_cm * cm * 0.01
    } else {
        0.0
    }
}

/// The jump exhaustion (`Player.jumpFromGround`): 0.2 sprinting, 0.05 otherwise.
pub fn jump_exhaustion(sprinting: bool) -> f32 {
    if sprinting { 0.2 } else { 0.05 }
}

// =============================================================================================
// `set_health` (D33)
// =============================================================================================

/// `ServerPlayer`'s last sent health, food and "saturation is zero": a `set_health` goes out
/// when any of them changed. The sentinels (−1e8 health, −99999999 food) force one after a
/// join or a respawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HealthSync {
    health: f32,
    food: i32,
    saturation_zero: bool,
}

impl Default for HealthSync {
    fn default() -> Self {
        Self::new()
    }
}

impl HealthSync {
    /// The sentinels of a joined or respawned player.
    pub const fn new() -> Self {
        Self {
            health: -1.0E8,
            food: -99_999_999,
            saturation_zero: true,
        }
    }

    /// The `set_health` values (health, food, saturation) when they changed since the last
    /// send, remembering them.
    #[allow(clippy::float_cmp, reason = "vanilla compares the sent values exactly")]
    pub fn check(&mut self, state: &LivingState) -> Option<(f32, i32, f32)> {
        let food = &state.food;
        let saturation_zero = food.saturation == 0.0;
        if state.health == self.health
            && food.food_level == self.food
            && saturation_zero == self.saturation_zero
        {
            return None;
        }
        self.health = state.health;
        self.food = food.food_level;
        self.saturation_zero = saturation_zero;
        Some((state.health, food.food_level, food.saturation))
    }
}

#[cfg(test)]
mod tests;
