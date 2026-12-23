//! The living state (M10 design D22, DM §5): health, absorption, the damage cooldown, hurt and
//! death times, the last damage source, kill credit, the combat tracker, attributes, effects,
//! food, item use, cooldowns, experience and the arrow count.
//!
//! The state's own keys ([`OWN_KEYS`]) have their codec here; each component (attributes,
//! effects, food, experience, respawn, M10b's impulse context) owns its keys.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::combat_tracker::CombatTracker;
use super::damage::DamageSource;
use super::effects::Effects;
use super::experience::Experience;
use super::food::FoodData;
use super::impulse::ImpulseContext;
use super::respawn::RespawnData;
use crate::attribute::map::AttributeMap;
use crate::inventory::cooldowns::ItemCooldowns;
use crate::inventory::use_state::UseState;

/// The keys of the living state itself (the components own the others).
pub const OWN_KEYS: [&str; 13] = [
    "Health",
    "HurtTime",
    "DeathTime",
    "AbsorptionAmount",
    "Fire",
    "Air",
    "TicksFrozen",
    "fall_distance",
    "invulnerable_time",
    "locator_bar_icon",
    "entered_nether_pos",
    "last_explosion_impact_pos",
    RAID_OMEN_POSITION_KEY,
];

/// Every key the living state owns in a player's file, those [`LivingState::write_nbt`] can
/// emit and [`LivingState::from_nbt`] reads: a save takes each from the state, and removes the
/// ones the state has no value for.
pub fn saved_keys() -> impl Iterator<Item = &'static str> {
    OWN_KEYS
        .into_iter()
        .chain([crate::attribute::map::KEY, super::effects::KEY])
        .chain(super::food::KEYS)
        .chain(super::experience::KEYS)
        .chain(super::respawn::KEYS)
        .chain([super::impulse::IMPACT_KEY, super::impulse::GRACE_KEY])
}

/// `LivingEntity`'s state (and `Player`'s parts of it); see the module documentation.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent entity flags"
)]
pub struct LivingState {
    /// `health` (synched index 9).
    pub health: f32,
    /// `absorptionAmount` (synched index 17 on players).
    pub absorption: f32,
    /// `invulnerableTime` in 26.3's name: 20 after a full hit, the half window is `> 10`.
    pub damage_cooldown: i32,
    /// `Entity.invulnerableTime` (26.3's general temporary invulnerability, saved as
    /// `invulnerable_time` when positive; not the damage cooldown).
    pub invulnerable_time: i32,
    /// `remainingFireTicks` (`Fire`; a player starts at −20, its fire-immune ticks).
    pub fire_ticks: i32,
    /// The air supply (`Air`, 300 at most for players).
    pub air: i32,
    /// `getMaxAirSupply`: 300, or Paper's `Bukkit.MaxAirSupply` of the file.
    pub max_air: i32,
    /// `ticksFrozen` (`TicksFrozen`).
    pub ticks_frozen: i32,
    /// `fallDistance` (`fall_distance`).
    pub fall_distance: f64,
    /// `startingToFallPosition` (players): where the current fall began.
    pub starting_to_fall_position: Option<Vec3>,
    /// `enteredNetherPosition` (players, saved as `entered_nether_pos`): where the
    /// player entered the nether, for the travel trigger on return.
    pub entered_nether_position: Option<Vec3>,
    /// `currentExplosionImpactPos` (players, saved as `last_explosion_impact_pos`).
    pub current_explosion_impact_pos: Option<Vec3>,
    /// `currentExplosionCause` (players): the entity that caused the explosion hit.
    pub current_explosion_cause: Option<crate::award::EntityFact>,
    /// `levitationStartPos` with its start time (players): where levitation began.
    pub levitation_start: Option<(Vec3, i64)>,
    /// `enteredLavaOnVehiclePosition` (players, not saved): where the player entered
    /// lava on its vehicle, for the ride-in-lava trigger.
    pub entered_lava_on_vehicle_position: Option<Vec3>,
    /// 26.4 `EntityFluidInteraction`: a water fluid was touched while moving since the last
    /// fluid update, so the fall distance is zeroed. Transient.
    pub touched_water: bool,
    /// `lastClimbablePos`: the last climbable block the entity was in (the fall location of
    /// the death messages); not saved.
    pub last_climbable_pos: Option<BlockPos>,
    /// `lastHurt`: the amount of the last hit inside the cooldown.
    pub last_hurt: f32,
    /// `hurtTime`.
    pub hurt_time: i32,
    /// `deathTime`.
    pub death_time: i32,
    /// `dead`.
    pub dead: bool,
    /// The last damage source and its game time (`lastDamageSource`, `lastDamageStamp`).
    pub last_damage: Option<(DamageSource, i64)>,
    /// `lastHurtMob` and its stamp (`setLastHurtMob`): the last living entity this one
    /// hurt, with the game time it was set (transient; cleared when that entity is not
    /// alive in the base tick).
    pub last_hurt_mob: Option<(crate::entity::EntityRef, i64)>,
    /// `lastHurtByMob` and its stamp (`setLastHurtByMob`, `resolveMobResponsibleForDamage`):
    /// the last living attacker, with the game time it was set (transient; forgotten
    /// after 100 ticks or when that entity is not alive).
    pub last_hurt_by_mob: Option<(crate::entity::EntityRef, i64)>,
    /// `discardFriction` (`setDiscardFriction`): while set, `travelInAir` applies no
    /// air drag (the breeze's long jump). Transient.
    pub discard_friction: bool,
    /// Kill credit: the player (entity id) who hurt this entity and the time (100 ticks).
    pub kill_credit: Option<(i32, i64)>,
    /// `combatTracker`.
    pub combat: CombatTracker,
    /// The attribute map (D21).
    pub attributes: AttributeMap,
    /// Active effects (D27).
    pub effects: Effects,
    /// Food (players, D28).
    pub food: FoodData,
    /// The item in use (D29).
    pub use_state: UseState,
    /// Item cooldowns (players, D29).
    pub cooldowns: ItemCooldowns,
    /// Experience (players, D15).
    pub experience: Experience,
    /// Respawn data and the last death location (players, D32).
    pub respawn: RespawnData,
    /// Arrows stuck in the entity (synched index 12; M10b B16).
    pub arrow_count: i32,
    /// The stingers stuck in the body (living data index 13; not saved).
    pub stinger_count: i32,
    /// `removeStingerTime`: the stingers' decay timer.
    pub remove_stinger_time: i32,
    /// `removeArrowTime`: the stuck arrows' decay timer (M10b B16, [`super::arrows`]).
    pub remove_arrow_time: i32,
    /// The impulse context (M10b B29; saved, [`super::impulse`]).
    pub impulse: ImpulseContext,
    /// `autoSpinAttackTicks`: the Riptide spin left (M10b B36; living flag bit 4, pose 4).
    pub spin_attack_ticks: i32,
    /// `autoSpinAttackItemStack`: the trident of the spin, the player's weapon until it ends
    /// (empty without a spin; not saved).
    pub spin_attack_item: plank_items::ItemStack,
    /// The weapons' memory: Wind Burst's queued bursts, the kinetic charge's contacts (M10b
    /// B44, B46; not saved).
    pub weapons: crate::combat::attack::WeaponMemory,
    /// `isFallFlying`: gliding (shared flag bit 7, M10b B31; not saved: Paper's `FallFlying`
    /// key is not written).
    pub fall_flying: bool,
    /// `fallFlyTicks`: the ticks spent gliding (M10b B31; not saved).
    pub fall_fly_ticks: i32,
    /// `ServerPlayer.raidOmenPosition` (M11e): where the bad omen became a raid omen, saved as
    /// `raid_omen_position` while set.
    pub raid_omen_position: Option<BlockPos>,
    /// A sculk catalyst took the experience: the death awards none (M11c2 SC; transient).
    pub skip_drop_experience: bool,
    /// The locator-bar icon (`locatorBarIcon`; saved as `locator_bar_icon`
    /// when it has data).
    pub waypoint_icon: super::waypoint_icon::WaypointIcon,
}

/// The saved key of [`LivingState::raid_omen_position`].
pub const RAID_OMEN_POSITION_KEY: &str = "raid_omen_position";

/// A player's fire-immune ticks (`Player.getFireImmuneTicks`): the starting fire ticks are the
/// negated value.
pub const PLAYER_FIRE_IMMUNE_TICKS: i32 = 20;

/// The players' maximum air supply (`getMaxAirSupply`).
pub const MAX_AIR: i32 = 300;

/// `lastHurtByPlayerMemoryTime`: how long a player keeps the kill credit.
pub const KILL_CREDIT_TICKS: i64 = 100;

impl LivingState {
    /// `getLuck()`: the luck attribute, cast to a float as vanilla reads it.
    pub fn luck(&self) -> f32 {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let luck = self.attributes.value("minecraft:luck") as f32;
        luck
    }

    /// A fresh player (`Player`'s defaults: 20 health, nothing else).
    pub fn new_player() -> Self {
        Self {
            health: 20.0,
            absorption: 0.0,
            damage_cooldown: 0,
            invulnerable_time: 0,
            fire_ticks: -PLAYER_FIRE_IMMUNE_TICKS,
            air: MAX_AIR,
            max_air: MAX_AIR,
            ticks_frozen: 0,
            fall_distance: 0.0,
            starting_to_fall_position: None,
            entered_nether_position: None,
            current_explosion_impact_pos: None,
            current_explosion_cause: None,
            levitation_start: None,
            entered_lava_on_vehicle_position: None,
            touched_water: false,
            last_climbable_pos: None,
            last_hurt: 0.0,
            hurt_time: 0,
            death_time: 0,
            dead: false,
            last_damage: None,
            last_hurt_mob: None,
            last_hurt_by_mob: None,
            discard_friction: false,
            kill_credit: None,
            combat: CombatTracker::default(),
            attributes: AttributeMap::for_player(),
            effects: Effects::default(),
            food: FoodData::default(),
            use_state: UseState::default(),
            cooldowns: ItemCooldowns::default(),
            experience: Experience::default(),
            respawn: RespawnData::default(),
            arrow_count: 0,
            stinger_count: 0,
            remove_stinger_time: 0,
            remove_arrow_time: 0,
            impulse: ImpulseContext::default(),
            spin_attack_ticks: 0,
            spin_attack_item: plank_items::ItemStack::EMPTY,
            weapons: crate::combat::attack::WeaponMemory::default(),
            fall_flying: false,
            fall_fly_ticks: 0,
            raid_omen_position: None,
            skip_drop_experience: false,
            waypoint_icon: super::waypoint_icon::WaypointIcon::default(),
        }
    }

    /// A fresh mob of `minecraft:entity_type` id `type_id` (M11a design §3.2, the
    /// `LivingEntity` constructor): the type's default attribute supplier, health at its
    /// maximum, no fire-immune ticks (fire 0), 300 air. A type without a supplier (never a
    /// mob) gets an empty one.
    pub fn new_mob(type_id: i32) -> Self {
        let supplier = u16::try_from(type_id)
            .ok()
            .and_then(plank_data::entities::entity_type)
            .and_then(|t| t.attributes)
            .unwrap_or(&[]);
        let mut state = Self {
            attributes: AttributeMap::with_supplier(supplier),
            fire_ticks: 0,
            ..Self::new_player()
        };
        state.health = state.max_health();
        state
    }

    /// Reads a player's saved state (`Entity.load` and `LivingEntity.readAdditionalSaveData`
    /// for the own keys): absent keys keep a fresh player's values, except `Fire` (0 as
    /// vanilla's reader); the health is clamped to the loaded maximum (`setHealth`).
    pub fn from_nbt(nbt: &Compound) -> Self {
        let fresh = Self::new_player();
        let mut state = Self {
            attributes: AttributeMap::from_nbt(nbt),
            effects: Effects::from_nbt(nbt),
            food: FoodData::from_nbt(nbt),
            experience: Experience::from_nbt(nbt),
            respawn: RespawnData::from_nbt(nbt),
            impulse: ImpulseContext::from_nbt(nbt),
            fall_distance: nbt.double("fall_distance").unwrap_or(0.0),
            fire_ticks: nbt.short("Fire").map_or(0, i32::from),
            air: nbt.short("Air").map_or(fresh.air, i32::from),
            max_air: nbt.int("Bukkit.MaxAirSupply").unwrap_or(MAX_AIR),
            ticks_frozen: nbt.int("TicksFrozen").unwrap_or(0),
            invulnerable_time: nbt.int("invulnerable_time").unwrap_or(0),
            absorption: nbt.float("AbsorptionAmount").unwrap_or(0.0).max(0.0),
            hurt_time: nbt.short("HurtTime").map_or(0, i32::from),
            death_time: nbt.short("DeathTime").map_or(0, i32::from),
            raid_omen_position: match nbt.get(RAID_OMEN_POSITION_KEY) {
                Some(Tag::IntArray(xyz)) if xyz.len() == 3 => {
                    Some(BlockPos::new(xyz[0], xyz[1], xyz[2]))
                }
                _ => None,
            },
            waypoint_icon: super::waypoint_icon::WaypointIcon::from_compound(
                nbt.compound("locator_bar_icon"),
            ),
            entered_nether_position: read_vec3(nbt, "entered_nether_pos"),
            current_explosion_impact_pos: read_vec3(nbt, "last_explosion_impact_pos"),
            ..fresh
        };
        let max = state.max_health();
        let health = nbt.float("Health").unwrap_or(max);
        state.health = if health.is_nan() {
            max
        } else {
            health.clamp(0.0, max)
        };
        state
    }

    /// Writes the owned keys into a player's save (`TicksFrozen` and `invulnerable_time` only
    /// when positive, as vanilla), then the components' keys.
    pub fn write_nbt(&self, out: &mut Compound) {
        out.insert("Health", Tag::Float(self.health));
        out.insert("HurtTime", Tag::Short(saturate_short(self.hurt_time)));
        out.insert("DeathTime", Tag::Short(saturate_short(self.death_time)));
        out.insert("AbsorptionAmount", Tag::Float(self.absorption));
        out.insert("Fire", Tag::Short(saturate_short(self.fire_ticks)));
        out.insert("Air", Tag::Short(saturate_short(self.air)));
        if self.ticks_frozen > 0 {
            out.insert("TicksFrozen", Tag::Int(self.ticks_frozen));
        }
        out.insert("fall_distance", Tag::Double(self.fall_distance));
        if self.invulnerable_time > 0 {
            out.insert("invulnerable_time", Tag::Int(self.invulnerable_time));
        }
        if let Some(pos) = self.raid_omen_position {
            out.insert(
                RAID_OMEN_POSITION_KEY,
                Tag::IntArray(vec![pos.x, pos.y, pos.z]),
            );
        }
        self.waypoint_icon.write_into(out);
        if let Some(pos) = self.entered_nether_position {
            out.insert("entered_nether_pos", vec3_tag(pos));
        }
        if let Some(pos) = self.current_explosion_impact_pos {
            out.insert("last_explosion_impact_pos", vec3_tag(pos));
        }
        self.attributes.write_nbt(out);
        self.effects.write_nbt(out);
        self.food.write_nbt(out);
        self.experience.write_nbt(out);
        self.respawn.write_nbt(out);
        self.impulse.write_nbt(out);
    }

    /// `isDeadOrDying`.
    pub fn is_dead_or_dying(&self) -> bool {
        self.health <= 0.0
    }

    /// `getMaxHealth`: the `max_health` attribute.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla narrows the attribute to float"
    )]
    pub fn max_health(&self) -> f32 {
        self.attributes
            .value(crate::attribute::definitions::names::MAX_HEALTH) as f32
    }

    /// `getMaxAbsorption`: the `max_absorption` attribute.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla narrows the attribute to float"
    )]
    pub fn max_absorption(&self) -> f32 {
        self.attributes
            .value(crate::attribute::definitions::names::MAX_ABSORPTION) as f32
    }

    /// `setAbsorptionAmount`: clamped to `0..=max_absorption`.
    pub fn set_absorption(&mut self, amount: f32) {
        let amount = if amount.is_nan() { 0.0 } else { amount };
        self.absorption = amount.clamp(0.0, self.max_absorption().max(0.0));
    }

    /// `setLastHurtMob(target)` at `stamp`: a living target is remembered, anything else
    /// (or `None`) clears the memory.
    pub fn set_last_hurt_mob(&mut self, target: Option<crate::entity::EntityRef>, stamp: i64) {
        self.last_hurt_mob = target.map(|target| (target, stamp));
    }

    /// The player who hurt this entity within the last 100 ticks at `game_time`
    /// (`getKillCredit`'s player memory).
    pub fn kill_credit_at(&self, game_time: i64) -> Option<i32> {
        self.kill_credit
            .filter(|(_, time)| game_time - time <= KILL_CREDIT_TICKS)
            .map(|(id, _)| id)
    }
}

/// A `Vec3` as vanilla's codec writes it (a list of three doubles).
fn vec3_tag(pos: Vec3) -> Tag {
    Tag::List(vec![
        Tag::Double(pos.x),
        Tag::Double(pos.y),
        Tag::Double(pos.z),
    ])
}

/// A `Vec3` list of three doubles, when `key` holds one.
fn read_vec3(nbt: &Compound, key: &str) -> Option<Vec3> {
    let tags = nbt.list(key)?;
    if tags.len() != 3 {
        return None;
    }
    let component = |tag: &Tag| match tag {
        Tag::Double(value) => Some(*value),
        _ => None,
    };
    Some(Vec3::new(
        component(&tags[0])?,
        component(&tags[1])?,
        component(&tags[2])?,
    ))
}

/// A counter saved as a short, as vanilla narrows it.
fn saturate_short(value: i32) -> i16 {
    i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
}

impl Default for LivingState {
    fn default() -> Self {
        Self::new_player()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "exact stored values")]
mod tests {
    use super::*;

    /// D22: the own keys round-trip with vanilla's types; `TicksFrozen` and
    /// `invulnerable_time` only when positive; the health is clamped to the maximum.
    #[test]
    fn own_keys_round_trip() {
        let mut nbt = Compound::new();
        nbt.insert("Health", Tag::Float(13.5));
        nbt.insert("HurtTime", Tag::Short(4));
        nbt.insert("DeathTime", Tag::Short(0));
        nbt.insert("AbsorptionAmount", Tag::Float(2.0));
        nbt.insert("Fire", Tag::Short(-20));
        nbt.insert("Air", Tag::Short(250));
        nbt.insert("TicksFrozen", Tag::Int(12));
        nbt.insert("fall_distance", Tag::Double(1.5));
        nbt.insert("invulnerable_time", Tag::Int(3));
        let state = LivingState::from_nbt(&nbt);
        assert_eq!(state.health, 13.5);
        assert_eq!(
            (state.hurt_time, state.air, state.fire_ticks),
            (4, 250, -20)
        );
        assert_eq!((state.ticks_frozen, state.invulnerable_time), (12, 3));
        let mut out = Compound::new();
        state.write_nbt(&mut out);
        for key in OWN_KEYS {
            assert_eq!(out.get(key), nbt.get(key), "{key}");
        }

        let mut fresh = Compound::new();
        LivingState::new_player().write_nbt(&mut fresh);
        assert!(!fresh.contains_key("TicksFrozen"));
        assert!(!fresh.contains_key("invulnerable_time"));
        assert_eq!(fresh.short("Fire"), Some(-20));
        assert_eq!(fresh.short("Air"), Some(300));

        let mut high = Compound::new();
        high.insert("Health", Tag::Float(40.0));
        assert_eq!(LivingState::from_nbt(&high).health, 20.0);
        assert_eq!(LivingState::from_nbt(&Compound::new()).health, 20.0);
    }

    /// A state with every optional value set. Spelled out without `..` on purpose: a new
    /// field does not compile until it is given a value here, so that a key it writes is
    /// compared with [`saved_keys`].
    fn state_with_everything_set() -> LivingState {
        let position = Vec3::new(1.0, 2.0, 3.0);
        let block = BlockPos::new(4, 5, 6);
        let entity = crate::entity::EntityRef::Player(7);
        let source = DamageSource::of("minecraft:generic");
        let attributes = Compound::new().with(
            "attributes",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("id", "minecraft:max_health")
                    .with("base", 30.0),
            )]),
        );
        let effects = Compound::new().with(
            "active_effects",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("id", "minecraft:speed")
                    .with("duration", 100),
            )]),
        );
        let place = Compound::new()
            .with("dimension", "minecraft:overworld")
            .with("pos", Tag::IntArray(vec![4, 5, 6]));
        let respawn = Compound::new()
            .with("respawn", Tag::Compound(place.clone()))
            .with("LastDeathLocation", Tag::Compound(place));
        let numbers = Compound::new()
            .with("foodLevel", 3)
            .with("foodTickTimer", 3)
            .with("foodSaturationLevel", 0.5f32)
            .with("foodExhaustionLevel", 0.5f32)
            .with("XpP", 0.5f32)
            .with("XpLevel", 5)
            .with("XpTotal", 5)
            .with("XpSeed", 5)
            .with("Score", 5);
        let mut impulse = ImpulseContext::default();
        impulse.set(position, 5);
        LivingState {
            health: 13.0,
            absorption: 0.5,
            damage_cooldown: 3,
            invulnerable_time: 3,
            fire_ticks: 7,
            air: 7,
            max_air: MAX_AIR,
            ticks_frozen: 3,
            fall_distance: 1.5,
            starting_to_fall_position: Some(position),
            entered_nether_position: Some(position),
            current_explosion_impact_pos: Some(position),
            current_explosion_cause: Some(crate::award::EntityFact::of("minecraft:creeper")),
            levitation_start: Some((position, 1)),
            entered_lava_on_vehicle_position: Some(position),
            touched_water: true,
            last_climbable_pos: Some(block),
            last_hurt: 1.0,
            hurt_time: 7,
            death_time: 7,
            dead: true,
            last_damage: Some((source, 1)),
            last_hurt_mob: Some((entity, 1)),
            last_hurt_by_mob: Some((entity, 1)),
            discard_friction: true,
            kill_credit: Some((7, 1)),
            combat: CombatTracker::default(),
            attributes: AttributeMap::from_nbt(&attributes),
            effects: Effects::from_nbt(&effects),
            food: FoodData::from_nbt(&numbers),
            use_state: UseState::default(),
            cooldowns: ItemCooldowns::default(),
            experience: Experience::from_nbt(&numbers),
            respawn: RespawnData::from_nbt(&respawn),
            arrow_count: 1,
            remove_arrow_time: 1,
            stinger_count: 1,
            remove_stinger_time: 1,
            impulse,
            spin_attack_ticks: 1,
            spin_attack_item: plank_items::ItemStack::EMPTY,
            weapons: crate::combat::attack::WeaponMemory::default(),
            fall_flying: true,
            fall_fly_ticks: 1,
            raid_omen_position: Some(block),
            skip_drop_experience: true,
            waypoint_icon: crate::living::waypoint_icon::WaypointIcon::from_compound(Some(
                &Compound::new()
                    .with("style", "minecraft:default")
                    .with("color", 255),
            )),
        }
    }

    /// A state with every optional value set writes exactly [`saved_keys`], and each of those
    /// keys is read back: without it the state written again differs.
    #[test]
    fn saved_keys_are_the_keys_written_and_read() {
        let written = |state: &LivingState| {
            let mut out = Compound::new();
            state.write_nbt(&mut out);
            out
        };
        let full = written(&state_with_everything_set());
        let mut emitted: Vec<&str> = full.iter().map(|(key, _)| key).collect();
        let mut listed: Vec<&str> = saved_keys().collect();
        emitted.sort_unstable();
        listed.sort_unstable();
        assert_eq!(emitted, listed);
        assert_eq!(written(&LivingState::from_nbt(&full)), full);
        for key in saved_keys() {
            let mut without = full.clone();
            without.remove(key);
            assert_ne!(
                written(&LivingState::from_nbt(&without)),
                full,
                "{key} is not read"
            );
        }
    }

    /// D22: the kill credit lasts 100 ticks.
    #[test]
    fn kill_credit_lasts_100_ticks() {
        let mut state = LivingState::new_player();
        state.kill_credit = Some((2, 1000));
        assert_eq!(state.kill_credit_at(1100), Some(2));
        assert_eq!(state.kill_credit_at(1101), None);
    }
}
