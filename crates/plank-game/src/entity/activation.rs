//! Paper's entity activation range (M10 design D7, `PF4`): activation boxes per player per
//! activation type, refreshed every tick; the 200-tick first-tick immunity; immunity checks
//! every 20 ticks; items' full tick when `(tick_count + id) % 4 == 0` and inactive ticks
//! otherwise; TNT and falling blocks never throttled; the "temporarily active" self-move
//! cancel for non-items; the piston keep-alive (20 ticks). Paper's settings are hard-wired to
//! their defaults (D2).
//!
//! # Model
//!
//! [`ActivationState`] holds what Paper keeps on the server and on each entity: the server tick
//! (`MinecraftServer.currentTick`, which counts **every** server tick, frozen ones included)
//! and, per entity id, `activatedTick`, `activatedImmunityTick` and `isTemporarilyActive`
//! ([`EntityActivation`]). Each entity tick of the level runs, in vanilla's order:
//!
//! 1. once per stepped tick, before the tick list, [`ActivationState::activate`]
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
//! despawn); that is the kind's code. Because the server tick also counts frozen ticks, the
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

use std::collections::HashMap;

use plank_data::entities::{ActivationType, entity_type};
use plank_data::shapes::Aabb;
use plank_types::Vec3;

use super::EntityBase;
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
/// Server ticks between two immunity checks of an inactive entity.
pub const IMMUNITY_CHECK_PERIOD: i64 = 20;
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
    type_info(type_id).is_some_and(|entity| {
        ALWAYS_ACTIVE_PREFIXES
            .iter()
            .any(|p| entity.class.starts_with(p))
            || ALWAYS_ACTIVE_CLASSES.contains(&entity.class)
    })
}

fn type_info(type_id: i32) -> Option<&'static plank_data::entities::EntityType> {
    u16::try_from(type_id).ok().and_then(entity_type)
}

fn class_is(type_id: i32, class: &str) -> bool {
    type_info(type_id).is_some_and(|t| t.class == class)
}

/// Whether `type_id` is `minecraft:item` (`ItemEntity`, whose gravity needs the 4-tick rule).
fn is_item(type_id: i32) -> bool {
    class_is(type_id, "item.ItemEntity")
}

/// Whether `type_id` is `minecraft:experience_orb`.
fn is_orb(type_id: i32) -> bool {
    class_is(type_id, "ExperienceOrb")
}

/// Whether `type_id` is `minecraft:firework_rocket` (never skipped).
fn is_firework(type_id: i32) -> bool {
    class_is(type_id, "projectile.FireworkRocketEntity")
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
    /// `remainingFireTicks`.
    pub remaining_fire_ticks: i32,
    /// `onGround`.
    pub on_ground: bool,
    /// In water and pushed by it (`isInWater() && isPushedByFluid()`).
    pub in_water: bool,
    /// `deltaMovement`.
    pub motion: Vec3,
}

impl ActivationFacts {
    /// The facts of the entity whose common fields are `base` (after its `commonTick`).
    /// Every entity M10 simulates is pushed by fluids, so "in water" is `wasTouchingWater`.
    pub fn of(base: &EntityBase) -> Self {
        Self {
            id: base.id,
            type_id: base.type_id,
            tick_count: base.tick_count,
            alive: base.is_alive(),
            portal_cooldown: base.portal_cooldown,
            remaining_fire_ticks: base.remaining_fire_ticks,
            on_ground: base.on_ground,
            in_water: base.physics.in_water,
            motion: base.motion,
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

/// `checkEntityImmunities` for the entity kinds M10 simulates (no mobs, no arrows): the ticks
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
    // SPIGOT-6644: orbs keep their 20-tick target refresh.
    if is_orb(facts.type_id) {
        return 20;
    }
    -1
}

/// The level's activation state; see the module documentation.
#[derive(Debug, Clone)]
pub struct ActivationState {
    server_tick: i64,
    simulation_distance: i32,
    entities: HashMap<i32, EntityActivation>,
}

impl Default for ActivationState {
    fn default() -> Self {
        Self {
            server_tick: 0,
            simulation_distance: DEFAULT_SIMULATION_DISTANCE,
            entities: HashMap::new(),
        }
    }
}

impl ActivationState {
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
    }

    /// `ActivationRange.activateEntities` for one stepped tick: `players` are the players'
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
        let height = f64::from(height);
        let server_tick = self.server_tick;
        for player in players {
            let max_box = inflate(player, f64::from(max_range), height);
            for &(id, type_id, entity_box) in candidates {
                if !intersects(&max_box, &entity_box) {
                    continue;
                }
                let entry = self.entities.entry(id).or_default();
                if server_tick <= entry.activated_tick {
                    continue;
                }
                if always_active(type_id) {
                    entry.activated_tick = server_tick;
                    continue;
                }
                let range = f64::from(range(activation_type(type_id)));
                if intersects(&inflate(player, range, height), &entity_box) {
                    entry.activated_tick = server_tick;
                }
            }
        }
    }

    /// `ActivationRange.checkIfActive` for the entity described by `facts`.
    pub fn check(&mut self, facts: &ActivationFacts) -> Activity {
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

    /// The piston keep-alive (`Entity.move` with `MoverType.PISTON`): active and immune for
    /// the next [`PISTON_KEEP_ALIVE`] server ticks.
    pub fn keep_alive(&mut self, id: i32) {
        let until = self.server_tick + i64::from(PISTON_KEEP_ALIVE);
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
/// [`ActivationState::check`] on the record's [`ActivationFacts`]); an unknown id is active.
pub fn is_active(world: &mut dyn BlockWorld, id: i32) -> bool {
    world
        .context()
        .entities
        .check_activation(id)
        .runs_full_tick()
}

#[cfg(test)]
mod tests;
