//! Paper's entity activation range (M10 design D7, `PF4`): activation boxes per player per
//! activation type, refreshed every tick; the 200-tick first-tick immunity; immunity checks
//! every 20 ticks; items' full tick when `(tick_count + id) % 4 == 0` and inactive ticks
//! otherwise; TNT and falling blocks never throttled; the "temporarily active" self-move
//! cancel for non-items; the piston keep-alive (20 ticks) and the slime block's (10). Paper's
//! settings are hard-wired to their defaults (D2).
//!
//! # Model
//!
//! [`ActivationState`] holds what Paper keeps on the server and on each entity: the server tick
//! (`MinecraftServer.currentTick`, which counts **every** server tick, frozen ones included)
//! and, per entity id, `activatedTick`, `activatedImmunityTick` and `isTemporarilyActive`
//! ([`EntityActivation`]). Each entity tick of the level runs, in vanilla's order:
//!
//! 1. once per server tick, a frozen one too, before the tick list,
//!    [`ActivationState::activate`]
//!    (`ActivationRange.activateEntities`): every player's box inflated by each activation
//!    type's range on the lateral axes and by the level height vertically; an entity whose box
//!    meets the box of its own type is active through this server tick. The test is a box test
//!    per axis, never a distance (S4: an orb 17.2 blocks away at |dx| 10, |dz| 14 stayed
//!    active);
//! 2. per entity, after its `commonTick` (which counts `tick_count` up),
//!    [`ActivationState::check`] (`ActivationRange.checkIfActive`): items on their
//!    `(tick_count + id) % 4 == 0` tick, never-throttled types, entities younger than 200 ticks,
//!    dead ones and ones with a portal cooldown are active; an entity activated through this
//!    server tick is active; otherwise, on every 20th server tick after its last activation,
//!    the immunities are checked ([`immunity`]): a non-negative answer activates it for that
//!    many ticks, a negative one makes it "temporarily active" for this tick (a non-item's own
//!    move of exactly its motion is then cancelled, [`ActivationState::cancels_self_move`]).
//!
//! An inactive entity runs its kind's inactive tick instead (items: pickup delay, age,
//! despawn; clouds: their end; mobs: `crate::entity::mob::tick::inactive_tick`, in which a
//! villager still thinks); that is the kind's code. Orbs, static entities, fangs and the other
//! kinds do nothing.
//!
//! # Projectiles
//!
//! Arrows, spectral arrows, llama spit, shulker bullets and fishing hooks are throttled like
//! other misc entities; throwables, fireballs, wind charges, wither skulls, firework rockets,
//! eyes of ender and tridents never are ([`always_active`]). An arrow is pushed by fluids only
//! while it is not stuck, and a resting arrow that is not stuck stays active (1). An inactive
//! tick does nothing, except that a stuck `minecraft:arrow` (not a spectral one) counts its
//! despawn `life` and a firework rocket riding an inactive vehicle ages and explodes
//! (`crate::entity::projectile::inactive_tick`).
//!
//! # Mobs (M11a design D12)
//!
//! A mob is checked with [`ActivationState::check_mob`] on its [`MobActivationFacts`]: a mob
//! leashed to a player is always active, and its immunities ([`mob_immunity`]) follow Paper's
//! chain for mobs, starting with the per-level wake-up budgets
//! ([`ActivationState::wakeups`], refilled by one per server tick in
//! [`ActivationState::activate`]).
//!
//! The state also keeps Paper's per-entity collision counter (`numCollisions`, the cap of
//! `pushEntities`; [`ActivationState::collisions`]), so it is forgotten with the entity. Because the server tick also counts frozen ticks, the
//! 20-tick immunity check only fires on a stepped tick that falls on it: in a frozen stepped
//! scenario an old orb far from every player never moves (S4), while an old item still does one
//! full tick every 4 steps (its `tick_count` only counts entity ticks).
//!
//! # Wiring
//!
//! The level keeps one [`ActivationState`] in its entity store
//! ([`super::store::EntityStore::activation`]); the application sets its server tick once per
//! tick at the top of the entity tracker pass ([`ActivationState::set_server_tick`]), frozen or
//! not, with the level's simulation distance
//! ([`ActivationState::set_simulation_distance`]). [`update_activation`] and [`is_active`] are
//! the entity phase's entry points over a [`BlockWorld`]; a removed entity's state is
//! forgotten by the store.

use plank_data::entities::{ActivationType, entity_type};
use plank_data::shapes::Aabb;
use plank_types::Vec3;
use rustc_hash::FxHashMap;

use super::EntityBase;
use super::ai::brain::activity::Activity as BrainActivity;
use super::ai::brain::memory::MemoryId;
use super::mob::kinds::is_animal;
use super::mob::kinds::llama::{LlamaData, llama_of};
use super::mob::species::Species;
use crate::world::BlockWorld;

/// `entity-activation-range.misc-activation-range`.
pub const MISC_RANGE: i32 = 16;
/// `entity-activation-range.animals-activation-range`.
pub const ANIMALS_RANGE: i32 = 32;
/// `entity-activation-range.monsters-activation-range`.
pub const MONSTERS_RANGE: i32 = 32;
/// `entity-activation-range.raiders-activation-range`.
pub const RAIDERS_RANGE: i32 = 64;
/// `entity-activation-range.water-activation-range`.
pub const WATER_RANGE: i32 = 16;
/// `entity-activation-range.villagers-activation-range`.
pub const VILLAGERS_RANGE: i32 = 32;
/// `entity-activation-range.flying-monsters-activation-range`.
pub const FLYING_MONSTERS_RANGE: i32 = 32;
/// Ticks of Paper's first-tick immunity.
pub const FIRST_TICK_IMMUNITY: i32 = 200;
/// Ticks a piston keeps a moved entity active.
pub const PISTON_KEEP_ALIVE: i32 = 20;
/// Ticks a slime block moving at an entity keeps it active.
pub const SLIME_KEEP_ALIVE: i32 = 10;
/// Spigot's `villagers-work-immunity-after` and `-for`.
pub const VILLAGER_WORK_AFTER: i64 = 100;
/// See [`VILLAGER_WORK_AFTER`].
pub const VILLAGER_WORK_FOR: i64 = 20;
/// The immunity of a villager in a panic, raid or hiding activity
/// (`villagers-active-for-panic`).
pub const VILLAGER_PANIC_FOR: i64 = 100;
/// Server ticks between two immunity checks of an inactive entity.
pub const IMMUNITY_CHECK_PERIOD: i64 = 20;
/// `wake-up-inactive.animals-max`, `-every` and `-for`.
pub const WAKE_ANIMALS: Wakeup = Wakeup {
    max: 4,
    every: 1200,
    ticks: 100,
};
/// `wake-up-inactive.villagers-max`, `-every` and `-for`.
pub const WAKE_VILLAGERS: Wakeup = Wakeup {
    max: 4,
    every: 600,
    ticks: 100,
};
/// `wake-up-inactive.monsters-max`, `-every` and `-for` (raiders share them).
pub const WAKE_MONSTERS: Wakeup = Wakeup {
    max: 8,
    every: 400,
    ticks: 100,
};
/// `wake-up-inactive.flying-monsters-max`, `-every` and `-for`.
pub const WAKE_FLYING: Wakeup = Wakeup {
    max: 8,
    every: 200,
    ticks: 100,
};
/// Paper's `collisions.max-entity-collisions` default.
pub const MAX_ENTITY_COLLISIONS: i32 = 8;

/// One of Spigot's inactive wake-up settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wakeup {
    /// The budget's maximum (refilled by one per tick).
    pub max: i32,
    /// The inactive ticks after which an entity may wake up.
    pub every: i64,
    /// The ticks a wake-up keeps it active.
    pub ticks: i64,
}

/// The wake-up budget of `activation` (index into [`ActivationState::wakeups`]) and its
/// settings: animals, villagers, monsters (and raiders), flying monsters; none for the others.
pub const fn wakeup_of(activation: ActivationType) -> Option<(usize, Wakeup)> {
    match activation {
        ActivationType::Animal => Some((0, WAKE_ANIMALS)),
        ActivationType::Villager => Some((1, WAKE_VILLAGERS)),
        ActivationType::Monster | ActivationType::Raider => Some((2, WAKE_MONSTERS)),
        ActivationType::FlyingMonster => Some((3, WAKE_FLYING)),
        _ => None,
    }
}

/// Spigot's `simulation-distance` default when the level does not say otherwise (it caps the
/// largest activation range at `(distance << 4) − 8`).
pub const DEFAULT_SIMULATION_DISTANCE: i32 = 10;
/// The squared lateral speed above which an entity counts as moving
/// (`checkEntityImmunities`, a float constant widened to double).
const MOVING_SPEED_SQR: f64 = 9.999_999_747_378_752E-6;
/// `Integer.MIN_VALUE`: the initial `activatedTick` and `activatedImmunityTick`.
const NEVER: i64 = i32::MIN as i64;

/// Paper's activation range of `activation` (D2).
pub const fn range(activation: ActivationType) -> i32 {
    match activation {
        ActivationType::Water => WATER_RANGE,
        ActivationType::FlyingMonster => FLYING_MONSTERS_RANGE,
        ActivationType::Villager => VILLAGERS_RANGE,
        ActivationType::Monster => MONSTERS_RANGE,
        ActivationType::Animal => ANIMALS_RANGE,
        ActivationType::Raider => RAIDERS_RANGE,
        ActivationType::Misc => MISC_RANGE,
    }
}

/// The activation type of the entity type with registry id `type_id` (misc when unknown).
pub fn activation_type(type_id: i32) -> ActivationType {
    type_info(type_id).map_or(ActivationType::Misc, |t| t.activation)
}

/// Classes (and class prefixes) Paper never throttles.
const ALWAYS_ACTIVE_PREFIXES: [&str; 4] = [
    "projectile.throwableitemprojectile.",
    "projectile.hurtingprojectile.",
    "vehicle.minecart.",
    "vehicle.boat.",
];
const ALWAYS_ACTIVE_CLASSES: [&str; 10] = [
    "player.Player",
    "projectile.EyeOfEnder",
    "boss.enderdragon.EnderDragon",
    "boss.wither.WitherBoss",
    "LightningBolt",
    "item.PrimedTnt",
    "item.FallingBlockEntity",
    "boss.enderdragon.EndCrystal",
    "projectile.FireworkRocketEntity",
    "projectile.arrow.ThrownTrident",
];

/// `ActivationRange.initializeEntityActivationState` with every range positive (Paper's
/// defaults): the types that are never throttled. Players, eyes of ender, throwable item
/// projectiles, the ender dragon, the wither, hurting projectiles (fireballs, wither skulls,
/// wind charges), lightning bolts, primed TNT, falling blocks, minecarts, boats, end crystals,
/// firework rockets and tridents.
pub fn always_active(type_id: i32) -> bool {
    type_flags(type_id) & ALWAYS_ACTIVE != 0
}

/// [`type_flags`]: [`always_active`].
const ALWAYS_ACTIVE: u8 = 1;
/// [`type_flags`]: an `item.ItemEntity`.
const ITEM: u8 = 2;
/// [`type_flags`]: an `ExperienceOrb`.
const ORB: u8 = 4;
/// [`type_flags`]: a `projectile.FireworkRocketEntity`.
const FIREWORK: u8 = 8;

/// The class tests of the entity type `type_id` as bits, computed once per type (the
/// activation range asks them for every entity and player every tick).
fn type_flags(type_id: i32) -> u8 {
    static FLAGS: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let flags = FLAGS.get_or_init(|| {
        plank_data::entities::ENTITY_TYPES
            .iter()
            .map(|entity| {
                let class = entity.class;
                let always = ALWAYS_ACTIVE_PREFIXES.iter().any(|p| class.starts_with(p))
                    || ALWAYS_ACTIVE_CLASSES.contains(&class);
                let mut bits = 0;
                if always {
                    bits |= ALWAYS_ACTIVE;
                }
                if class == "item.ItemEntity" {
                    bits |= ITEM;
                }
                if class == "ExperienceOrb" {
                    bits |= ORB;
                }
                if class == "projectile.FireworkRocketEntity" {
                    bits |= FIREWORK;
                }
                bits
            })
            .collect()
    });
    usize::try_from(type_id)
        .ok()
        .and_then(|id| flags.get(id))
        .copied()
        .unwrap_or(0)
}

fn type_info(type_id: i32) -> Option<&'static plank_data::entities::EntityType> {
    u16::try_from(type_id).ok().and_then(entity_type)
}

/// Whether `type_id` is `minecraft:item` (`ItemEntity`, whose gravity needs the 4-tick rule).
fn is_item(type_id: i32) -> bool {
    type_flags(type_id) & ITEM != 0
}

/// Whether `type_id` is `minecraft:experience_orb`.
fn is_orb(type_id: i32) -> bool {
    type_flags(type_id) & ORB != 0
}

/// Whether `type_id` is `minecraft:firework_rocket` (never skipped).
fn is_firework(type_id: i32) -> bool {
    type_flags(type_id) & FIREWORK != 0
}

/// Ghasts, happy ghasts and phantoms (`ActivationRange.ENTITIES_THAT_FLY`).
fn flies(type_id: i32) -> bool {
    type_info(type_id).is_some_and(|t| {
        matches!(
            t.name,
            "minecraft:ghast" | "minecraft:happy_ghast" | "minecraft:phantom"
        )
    })
}

/// What Paper keeps on one entity for the activation range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityActivation {
    /// `activatedTick`: the last server tick the entity is active through.
    pub activated_tick: i64,
    /// `activatedImmunityTick`: the piston keep-alive.
    pub immunity_tick: i64,
    /// `isTemporarilyActive`: this tick runs only because of an immunity check that found no
    /// immunity.
    pub temporarily_active: bool,
}

impl Default for EntityActivation {
    fn default() -> Self {
        Self {
            activated_tick: NEVER,
            immunity_tick: NEVER,
            temporarily_active: false,
        }
    }
}

/// What the activation check reads from an entity at its tick.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the entity"
)]
pub struct ActivationFacts {
    /// The entity id.
    pub id: i32,
    /// The `minecraft:entity_type` registry id.
    pub type_id: i32,
    /// `tickCount`, already counted up by this tick's `commonTick`.
    pub tick_count: i32,
    /// `isAlive`.
    pub alive: bool,
    /// `PortalCooldown`.
    pub portal_cooldown: i32,
    /// `portalProcess != null && !portalProcess.hasExpired()`.
    pub in_portal: bool,
    /// `remainingFireTicks`.
    pub remaining_fire_ticks: i32,
    /// `onGround`.
    pub on_ground: bool,
    /// In water and pushed by it (`isInWater() && isPushedByFluid()`).
    pub in_water: bool,
    /// `deltaMovement`.
    pub motion: Vec3,
    /// `isInGround()` of an arrow (spectral arrows and tridents too); `None` for the rest.
    pub arrow_in_ground: Option<bool>,
}

impl ActivationFacts {
    /// The facts of the entity whose common fields are `base` (after its `commonTick`),
    /// taking it to be pushed by fluids, so "in water" is `wasTouchingWater`; the caller
    /// clears it for a kind that is not.
    pub fn of(base: &EntityBase) -> Self {
        Self {
            id: base.id,
            type_id: base.type_id,
            tick_count: base.tick_count,
            alive: base.is_alive(),
            portal_cooldown: base.portal_cooldown,
            in_portal: base.portal.is_some_and(|process| !process.has_expired()),
            remaining_fire_ticks: base.remaining_fire_ticks,
            on_ground: base.on_ground,
            in_water: base.physics.in_water,
            motion: base.motion,
            arrow_in_ground: None,
        }
    }

    /// The facts of the stored `entity`: [`of`](Self::of) its base, with what an arrow adds
    /// (a stuck arrow is not pushed by fluids).
    pub fn of_entity(entity: &super::Entity) -> Self {
        let facts = Self::of(&entity.base);
        let super::EntityKind::Projectile(projectile) = &entity.kind else {
            return facts;
        };
        match projectile.kind.arrow() {
            Some(arrow) => Self {
                in_water: facts.in_water && !arrow.in_ground,
                arrow_in_ground: Some(arrow.in_ground),
                ..facts
            },
            None => facts,
        }
    }
}

/// The answer of [`ActivationState::check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// The full tick runs.
    Active,
    /// The full tick runs because of an immunity check that found no immunity: a non-item's
    /// own move of exactly its motion is cancelled.
    TemporarilyActive,
    /// The kind's inactive tick runs instead.
    Inactive,
}

impl Activity {
    /// Whether the full tick runs.
    pub const fn runs_full_tick(self) -> bool {
        !matches!(self, Self::Inactive)
    }
}

/// `checkEntityImmunities` for the entities that are no mobs: the ticks
/// of immunity to grant, or −1 for none. Paper's inactive wake-ups apply to villagers, animals,
/// monsters and flying monsters only.
pub fn immunity(facts: &ActivationFacts, entity: &EntityActivation, server_tick: i64) -> i64 {
    if facts.remaining_fire_ticks > 0 {
        return 2;
    }
    if entity.immunity_tick >= server_tick {
        return 1;
    }
    if activation_type(facts.type_id) != ActivationType::Water && facts.in_water {
        return 100;
    }
    let lateral = facts.motion.x * facts.motion.x + facts.motion.z * facts.motion.z;
    if !facts.on_ground || lateral > MOVING_SPEED_SQR {
        return 100;
    }
    // Paper's next rule (`!onGround` and not a flier: 10) cannot apply after the one above.
    if flies(facts.type_id) && !facts.on_ground {
        return 10;
    }
    if facts.arrow_in_ground == Some(false) {
        return 1;
    }
    // SPIGOT-6644: orbs keep their 20-tick target refresh.
    if is_orb(facts.type_id) {
        return 20;
    }
    -1
}

/// What the activation check reads from a mob at its tick (design D12), on top of the
/// common [`ActivationFacts`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the mob"
)]
pub struct MobActivationFacts {
    /// The common facts.
    pub base: ActivationFacts,
    /// Leashed to a player (always active).
    pub leashed_to_player: bool,
    /// At its last climbable position (`blockPosition().equals(lastClimbablePos)`).
    pub at_last_climbable: bool,
    /// `isJumping`.
    pub jumping: bool,
    /// `hurtTime > 0`.
    pub hurt: bool,
    /// Any active effect.
    pub has_effects: bool,
    /// `isFreezing`: frozen ticks above 0.
    pub freezing: bool,
    /// `getTarget() != null` (the raw target).
    pub has_target: bool,
    /// An `Animal` that is a baby or in love.
    pub animal_baby_or_in_love: bool,
    /// The target selector has a running goal (`targetSelector.hasTasks()`).
    pub target_goal_running: bool,
    /// An ignited creeper (M11b CS).
    pub ignited_creeper: bool,
    /// A bee whose anger has not ended.
    pub angry_bee: bool,
    /// A villager whose brain has the hide, pre-raid, raid or panic activity active.
    pub panicking_villager: bool,
    /// A villager whose brain has the work activity active.
    pub working_villager: bool,
    /// A llama in a caravan.
    pub llama_in_caravan: bool,
    /// A sheared sheep.
    pub sheared_sheep: bool,
}

impl MobActivationFacts {
    /// The facts of the stored mob `entity` (after its `commonTick`) at `game_time`;
    /// `None` for another kind. A leash holder is another entity, so
    /// [`leashed_to_player`](Self::leashed_to_player) is the caller's ([`is_active`]).
    pub fn of(entity: &super::Entity, game_time: i64) -> Option<Self> {
        let super::EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        let base = &entity.base;
        let living = &mob.living;
        let in_love = mob.mob.ageable.is_some_and(|a| a.in_love > 0);
        let brain = mob.ai.as_ref().and_then(|ai| ai.brain.as_deref());
        // `getTarget`: these brain mobs answer with their attack target memory; the
        // others keep it in the mob's own field.
        let has_target = match mob.species {
            Species::Warden(_) | Species::Breeze(_) | Species::Frog(_) | Species::Axolotl(_) => {
                brain.is_some_and(|b| b.memories.entity(MemoryId::AttackTarget).is_some())
            }
            _ => mob.mob.target.is_some(),
        };
        let villager_brain = brain.filter(|_| matches!(mob.species, Species::Villager(_)));
        let active = |activity| villager_brain.is_some_and(|b| b.is_active(activity));
        let pushed = mob.species.is_pushed_by_fluid() && !mob.species.is_water_creature();
        Some(Self {
            base: ActivationFacts {
                alive: base.is_alive() && living.health > 0.0,
                in_water: base.physics.in_water && pushed,
                ..ActivationFacts::of(base)
            },
            leashed_to_player: false,
            at_last_climbable: living.last_climbable_pos == Some(base.block_pos()),
            jumping: mob.mob.body.jumping,
            hurt: living.hurt_time > 0,
            has_effects: !living.effects.is_empty(),
            freezing: base.ticks_frozen > 0,
            has_target,
            animal_baby_or_in_love: is_animal(&mob.species) && (mob.is_baby() || in_love),
            target_goal_running: mob.ai.as_ref().is_some_and(|ai| ai.targets.has_running()),
            ignited_creeper: matches!(
                &mob.species,
                Species::Creeper(creeper) if creeper.ignited
            ),
            angry_bee: matches!(
                &mob.species,
                Species::Bee(bee) if bee.anger.end_time > 0 && bee.anger.end_time > game_time
            ),
            panicking_villager: [
                BrainActivity::Hide,
                BrainActivity::PreRaid,
                BrainActivity::Raid,
                BrainActivity::Panic,
            ]
            .into_iter()
            .any(active),
            working_villager: active(BrainActivity::Work),
            llama_in_caravan: llama_of(mob).is_some_and(LlamaData::in_caravan),
            sheared_sheep: matches!(&mob.species, Species::Sheep(sheep) if sheep.sheared),
        })
    }
}

/// `checkInactiveWakeup`: the wake-up ticks when the mob's type has a budget left and it has
/// been inactive longer than the type's period (one budget unit is spent), else −1.
fn inactive_wakeup(
    type_id: i32,
    entity: &EntityActivation,
    server_tick: i64,
    wakeups: &mut [i32; 4],
) -> i64 {
    let Some((index, wakeup)) = wakeup_of(activation_type(type_id)) else {
        return -1;
    };
    let inactive_for = server_tick - entity.activated_tick;
    if inactive_for > wakeup.every && wakeups[index] > 0 {
        wakeups[index] -= 1;
        return wakeup.ticks;
    }
    -1
}

/// `checkEntityImmunities` for a mob (design D12), in Paper's order: the wake-up budget, fire
/// 2, the piston keep-alive 1, in water 100 (not for water types), airborne or moving 100,
/// climbing / jumping / hurt / any effect / freezing 1, a target 20, an angry bee 20, a
/// villager in panic 100, a villager at work that has been outside for 100 ticks 20, a llama
/// in a caravan 1, an animal that is a baby or in love 5, a sheared sheep 1, an ignited
/// creeper 20, a running target goal 0; else −1. `wakeups` are the level's budgets.
///
/// Paper also keeps a bee active whose moving target is its hive or flower. The moving
/// target is only ever set by the move-to-block goal, which no bee has, so that rule never
/// answers.
pub fn mob_immunity(
    facts: &MobActivationFacts,
    entity: &EntityActivation,
    server_tick: i64,
    wakeups: &mut [i32; 4],
) -> i64 {
    let base = &facts.base;
    let wakeup = inactive_wakeup(base.type_id, entity, server_tick, wakeups);
    if wakeup > -1 {
        return wakeup;
    }
    if base.remaining_fire_ticks > 0 {
        return 2;
    }
    if entity.immunity_tick >= server_tick {
        return 1;
    }
    if activation_type(base.type_id) != ActivationType::Water && base.in_water {
        return 100;
    }
    let lateral = base.motion.x * base.motion.x + base.motion.z * base.motion.z;
    if !base.on_ground || lateral > MOVING_SPEED_SQR {
        return 100;
    }
    // Paper's `!onGround` and not a flier rule (10) cannot apply after the one above.
    if facts.at_last_climbable || facts.jumping || facts.hurt || facts.has_effects || facts.freezing
    {
        return 1;
    }
    if facts.has_target {
        return 20;
    }
    if facts.angry_bee {
        return 20;
    }
    if facts.panicking_villager {
        return VILLAGER_PANIC_FOR;
    }
    if facts.working_villager && server_tick - entity.activated_tick >= VILLAGER_WORK_AFTER {
        return VILLAGER_WORK_FOR;
    }
    if facts.llama_in_caravan {
        return 1;
    }
    if facts.animal_baby_or_in_love {
        return 5;
    }
    if facts.sheared_sheep {
        return 1;
    }
    if facts.ignited_creeper {
        return 20;
    }
    if facts.target_goal_running {
        return 0;
    }
    -1
}

/// The level's activation state; see the module documentation.
#[derive(Debug, Clone)]
pub struct ActivationState {
    server_tick: i64,
    simulation_distance: i32,
    entities: FxHashMap<i32, EntityActivation>,
    /// `wakeupInactiveRemaining{Animals, Villagers, Monsters, Flying}` of the level.
    wakeups: [i32; 4],
    /// Paper's `numCollisions` per entity id (`pushEntities`' cap).
    collisions: FxHashMap<i32, i32>,
    /// Every activation range 0: Paper's `defaultActivationState`, every entity always ticks
    /// (the lockstep test mode, ADR 0029; not a setting of the server).
    disabled: bool,
}

impl Default for ActivationState {
    fn default() -> Self {
        Self {
            server_tick: 0,
            simulation_distance: DEFAULT_SIMULATION_DISTANCE,
            entities: FxHashMap::default(),
            wakeups: [0; 4],
            collisions: FxHashMap::default(),
            disabled: false,
        }
    }
}

impl ActivationState {
    /// Sets every activation range to 0, so every entity ticks every tick (the lockstep test
    /// mode, ADR 0029).
    pub const fn disable(&mut self) {
        self.disabled = true;
    }

    /// A state at server tick 0 with no entity seen and the default simulation distance.
    pub fn new() -> Self {
        Self::default()
    }

    /// The simulation distance that caps the largest activation range.
    pub const fn simulation_distance(&self) -> i32 {
        self.simulation_distance
    }

    /// Sets the level's simulation distance (the application's setting).
    pub fn set_simulation_distance(&mut self, distance: i32) {
        self.simulation_distance = distance;
    }

    /// `MinecraftServer.currentTick`.
    pub const fn server_tick(&self) -> i64 {
        self.server_tick
    }

    /// Sets the server tick (the application calls it every tick, frozen or not).
    pub fn set_server_tick(&mut self, tick: i64) {
        self.server_tick = tick;
    }

    /// What is kept on the entity `id` (defaults for one never seen).
    pub fn entity(&self, id: i32) -> EntityActivation {
        self.entities.get(&id).copied().unwrap_or_default()
    }

    /// The entity `id` left the level: its state goes.
    pub fn forget(&mut self, id: i32) {
        self.entities.remove(&id);
        self.collisions.remove(&id);
    }

    /// The level's wake-up budgets left this tick: animals, villagers, monsters (with
    /// raiders), flying monsters.
    pub const fn wakeups(&self) -> [i32; 4] {
        self.wakeups
    }

    /// Paper's `numCollisions` of the entity `id` (0 for one never pushed).
    pub fn collisions(&self, id: i32) -> i32 {
        self.collisions.get(&id).copied().unwrap_or(0)
    }

    /// Sets Paper's `numCollisions` of the entity `id`.
    pub fn set_collisions(&mut self, id: i32, count: i32) {
        if count == 0 {
            self.collisions.remove(&id);
        } else {
            self.collisions.insert(id, count);
        }
    }

    /// `ActivationRange.activateEntities` for one server tick: `players` are the players'
    /// boxes, `candidates` the entities of the level as `(id, type id, box)`. The largest range
    /// is capped by `simulation_distance`; the vertical inflation is the level height
    /// `height`.
    pub fn activate(
        &mut self,
        players: &[Aabb],
        candidates: &[(i32, i32, Aabb)],
        simulation_distance: i32,
        height: i32,
    ) {
        let max_range = [
            MONSTERS_RANGE,
            ANIMALS_RANGE,
            RAIDERS_RANGE,
            MISC_RANGE,
            FLYING_MONSTERS_RANGE,
            WATER_RANGE,
            VILLAGERS_RANGE,
        ]
        .into_iter()
        .max()
        .unwrap_or(MISC_RANGE)
        .min((simulation_distance << 4) - 8);
        // Paper refills the wake-up budgets by one per level per tick, up to their maximums.
        for (budget, wakeup) in
            self.wakeups
                .iter_mut()
                .zip([WAKE_ANIMALS, WAKE_VILLAGERS, WAKE_MONSTERS, WAKE_FLYING])
        {
            *budget = (*budget + 1).min(wakeup.max);
        }
        let height = f64::from(height);
        let server_tick = self.server_tick;
        // Paper walks players, then entities; an entity's outcome depends only on the
        // players in order (the first whose reach activates it wins, later ones skip it), so
        // walking entities, then players, gives the same state with one map lookup per
        // entity and a stop at the first activation.
        let max_boxes: Vec<Aabb> = players
            .iter()
            .map(|player| inflate(player, f64::from(max_range), height))
            .collect();
        for &(id, type_id, entity_box) in candidates {
            let Some(first) = max_boxes
                .iter()
                .position(|max_box| intersects(max_box, &entity_box))
            else {
                continue;
            };
            let entry = self.entities.entry(id).or_default();
            let mut type_range: Option<f64> = None;
            for (player, max_box) in players.iter().zip(&max_boxes).skip(first) {
                if !intersects(max_box, &entity_box) {
                    continue;
                }
                if server_tick <= entry.activated_tick {
                    break;
                }
                if always_active(type_id) {
                    entry.activated_tick = server_tick;
                    break;
                }
                let range =
                    *type_range.get_or_insert_with(|| f64::from(range(activation_type(type_id))));
                if intersects(&inflate(player, range, height), &entity_box) {
                    entry.activated_tick = server_tick;
                    break;
                }
            }
        }
    }

    /// `ActivationRange.checkIfActive` for the entity described by `facts`.
    pub fn check(&mut self, facts: &ActivationFacts) -> Activity {
        if self.disabled {
            return Activity::Active;
        }
        let type_id = facts.type_id;
        if is_firework(type_id)
            || (is_item(type_id) && facts.tick_count.wrapping_add(facts.id) % 4 == 0)
        {
            return Activity::Active;
        }
        if always_active(type_id)
            || facts.tick_count < FIRST_TICK_IMMUNITY
            || !facts.alive
            || facts.portal_cooldown > 0
            || facts.in_portal
        {
            return Activity::Active;
        }
        let server_tick = self.server_tick;
        let entry = self.entities.entry(facts.id).or_default();
        let mut active = entry.activated_tick >= server_tick;
        entry.temporarily_active = false;
        if !active && (server_tick - entry.activated_tick - 1) % IMMUNITY_CHECK_PERIOD == 0 {
            let granted = immunity(facts, entry, server_tick);
            if granted >= 0 {
                entry.activated_tick = server_tick + granted;
            } else {
                entry.temporarily_active = true;
            }
            active = true;
        }
        if !active {
            Activity::Inactive
        } else if entry.temporarily_active {
            Activity::TemporarilyActive
        } else {
            Activity::Active
        }
    }

    /// `ActivationRange.checkIfActive` for the mob described by `facts` (design D12): the
    /// same rules as [`ActivationState::check`] plus the leash rule, with the mob immunity
    /// chain ([`mob_immunity`]).
    pub fn check_mob(&mut self, facts: &MobActivationFacts) -> Activity {
        if self.disabled {
            return Activity::Active;
        }
        let base = &facts.base;
        if always_active(base.type_id)
            || base.tick_count < FIRST_TICK_IMMUNITY
            || !base.alive
            || base.portal_cooldown > 0
            || base.in_portal
            || facts.leashed_to_player
        {
            return Activity::Active;
        }
        let server_tick = self.server_tick;
        let mut wakeups = self.wakeups;
        let entry = self.entities.entry(base.id).or_default();
        let mut active = entry.activated_tick >= server_tick;
        entry.temporarily_active = false;
        if !active && (server_tick - entry.activated_tick - 1) % IMMUNITY_CHECK_PERIOD == 0 {
            let granted = mob_immunity(facts, entry, server_tick, &mut wakeups);
            if granted >= 0 {
                entry.activated_tick = server_tick + granted;
            } else {
                entry.temporarily_active = true;
            }
            active = true;
        }
        let temporarily = entry.temporarily_active;
        self.wakeups = wakeups;
        if !active {
            Activity::Inactive
        } else if temporarily {
            Activity::TemporarilyActive
        } else {
            Activity::Active
        }
    }

    /// The piston keep-alive (`Entity.move` with `MoverType.PISTON`): active and immune for
    /// the next [`PISTON_KEEP_ALIVE`] server ticks.
    pub fn keep_alive(&mut self, id: i32) {
        self.keep_alive_for(id, PISTON_KEEP_ALIVE);
    }

    /// Active and immune for at least the next `ticks` server ticks.
    pub fn keep_alive_for(&mut self, id: i32, ticks: i32) {
        let until = self.server_tick + i64::from(ticks);
        let entry = self.entities.entry(id).or_default();
        entry.activated_tick = entry.activated_tick.max(until);
        entry.immunity_tick = entry.immunity_tick.max(until);
    }

    /// Whether the entity `id` runs this tick only because of an immunity check.
    pub fn is_temporarily_active(&self, id: i32) -> bool {
        self.entities.get(&id).is_some_and(|e| e.temporarily_active)
    }

    /// Paper's "ignore movement changes while inactive" in `Entity.move`: a temporarily active
    /// entity that is not an item and moves itself (`MoverType.SELF`) by exactly its motion
    /// has its motion zeroed and does not move.
    pub fn cancels_self_move(&self, id: i32, type_id: i32, delta_is_motion: bool) -> bool {
        delta_is_motion && !is_item(type_id) && self.is_temporarily_active(id)
    }
}

/// `AABB.inflate(lateral, vertical, lateral)`.
fn inflate(aabb: &Aabb, lateral: f64, vertical: f64) -> Aabb {
    [
        aabb[0] - lateral,
        aabb[1] - vertical,
        aabb[2] - lateral,
        aabb[3] + lateral,
        aabb[4] + vertical,
        aabb[5] + lateral,
    ]
}

fn intersects(a: &Aabb, b: &Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// Step 6b (c): refreshes every player's activation boxes and marks the active entities
/// ([`ActivationState::activate`] over the store's players and loaded records).
pub fn update_activation(world: &mut dyn BlockWorld) {
    let height = world.height();
    world.context().entities.update_activation(height);
}

/// Whether the entity `id` gets its full tick this tick (`ActivationRange.checkIfActive`,
/// [`ActivationState::check`] on the record's [`ActivationFacts`], or
/// [`ActivationState::check_mob`] on a mob's [`MobActivationFacts`]); an unknown id is active.
pub fn is_active(world: &mut dyn BlockWorld, id: i32) -> bool {
    let game_time = world.game_time();
    let entities = &world.context_ref().entities;
    if let Some(mut facts) = entities
        .get(id)
        .and_then(|entity| MobActivationFacts::of(entity, game_time))
    {
        facts.leashed_to_player = leashed_to_player(world.as_dyn(), id);
        let store = &mut world.context().entities;
        return store.activation.check_mob(&facts).runs_full_tick();
    }
    let store = &mut world.context().entities;
    store.check_activation(id).runs_full_tick()
}

/// `getLeashHolder() instanceof Player` of the stored mob `id`.
fn leashed_to_player(world: &dyn BlockWorld, id: i32) -> bool {
    let holder = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(super::EntityKind::Mob(mob)) => mob
            .mob
            .leash
            .as_ref()
            .and_then(super::leash::LeashData::holder)
            .and_then(super::leash::Holder::entity),
        _ => None,
    };
    holder.is_some_and(|uuid| world.players().iter().any(|player| player.uuid == uuid))
}

#[cfg(test)]
mod outside_tests;
#[cfg(test)]
mod tests;
