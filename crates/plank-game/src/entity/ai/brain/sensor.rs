//! Sensors (M11a design §3.4 BR, A6.3): nearest living entities, hurt by, food
//! temptations, nearest adult and the mob-specific sensors.
//!
//! A sensor draws its first delay `E.nextInt(scanRate)` when the brain is built (sensor list
//! order). Every brain tick it counts down first and fires when the count is 0 or less, then
//! waits `scanRate` again: a delay of 0 or 1 fires on the first brain tick, a delay `d >= 1`
//! on brain tick `d`. The counters move per brain tick, so EAR-inactive ticks and `NoAI`
//! freeze them.

use super::memory::{FOLLOW_RANGE, Memories, MemoryId, MemoryValue, NearestVisible};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::mob::kinds;
use crate::util::java_random::JavaRandom;

/// The tempt range attribute (`TemptingSensor`).
pub const TEMPT_RANGE: &str = "minecraft:tempt_range";

/// `LivingEntity.getLastDamageSource`'s window in ticks.
pub const DAMAGE_SOURCE_TIMEOUT: i64 = 40;

/// A sensor type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorKind {
    /// `NearestLivingEntitySensor`.
    NearestLivingEntities,
    /// `HurtBySensor`.
    HurtBy,
    /// `TemptingSensor.forAnimal` (the food temptations).
    FoodTemptations,
    /// `AdultSensor`.
    NearestAdult,
    /// `AdultSensorAnyType` (M11d HG): the nearest visible adult of any type.
    NearestAdultAnyType,
    /// A mob's own `MobSensor`.
    Mob(MobSensorKind),
    /// `PlayerSensor` (M11c1, HG).
    NearestPlayers,
    /// `NearestItemSensor` (M11c1, PG).
    NearestItems,
    /// `HoglinSpecificSensor` (M11c1, HG).
    HoglinSpecific,
    /// `PiglinSpecificSensor` (M11c1, PG).
    PiglinSpecific,
    /// `PiglinBruteSpecificSensor` (M11c1, PG).
    PiglinBruteSpecific,
    /// `FrogAttackablesSensor` (M11d FR): the nearest eatable attackable entity.
    FrogAttackables,
    /// `TemptingSensor` with the frog's food (M11d FR).
    FrogTemptations,
    /// `TemptingSensor` with the nautilus's food (M11d NT).
    NautilusTemptations,
    /// `IsInWaterSensor` (M11d FR).
    IsInWater,
    /// Village bed search (M11e seam).
    NearestBed,
    /// Village hostile detection (M11e seam).
    VillagerHostiles,
    /// Village baby detection (M11e seam).
    VillagerBabies,
    /// Village secondary job-site detection (M11e seam).
    SecondaryPois,
    /// Village golem detection (M11e seam).
    GolemDetected,
    /// `AxolotlAttackablesSensor` (M11d AX).
    AxolotlAttackables,
    /// `BreezeAttackEntitySensor` (M11c2, BR).
    BreezeAttackEntity,
    /// `WardenEntitySensor` (M11c2, WD).
    WardenEntity,
}

impl SensorKind {
    /// The `minecraft:sensor_type` registry path.
    pub const fn name(self) -> &'static str {
        match self {
            Self::NearestLivingEntities => "nearest_living_entities",
            Self::HurtBy => "hurt_by",
            Self::FoodTemptations => "food_temptations",
            Self::NearestAdult => "nearest_adult",
            Self::NearestAdultAnyType => "nearest_adult_any_type",
            Self::Mob(MobSensorKind::ArmadilloScareDetected) => "armadillo_scare_detected",
            Self::NearestPlayers => "nearest_players",
            Self::NearestItems => "nearest_items",
            Self::HoglinSpecific => "hoglin_specific_sensor",
            Self::PiglinSpecific => "piglin_specific_sensor",
            Self::PiglinBruteSpecific => "piglin_brute_specific_sensor",
            Self::FrogAttackables => "frog_attackables",
            Self::FrogTemptations => "frog_temptations",
            Self::NautilusTemptations => "nautilus_temptations",
            Self::IsInWater => "is_in_water",
            Self::NearestBed => "nearest_bed",
            Self::VillagerHostiles => "villager_hostiles",
            Self::VillagerBabies => "villager_babies",
            Self::SecondaryPois => "secondary_pois",
            Self::GolemDetected => "golem_detected",
            Self::AxolotlAttackables => "axolotl_attackables",
            Self::BreezeAttackEntity => "breeze_attack_entity_sensor",
            Self::WardenEntity => "warden_entity_sensor",
        }
    }

    /// The sensor's scan rate in ticks (Paper's `tick-rates.sensor` defaults change none of
    /// these).
    pub const fn scan_rate(self) -> i32 {
        match self {
            Self::Mob(kind) => kind.scan_rate(),
            Self::SecondaryPois => 40,
            Self::GolemDetected => 200,
            _ => 20,
        }
    }

    /// `requires()`: the memories the sensor registers.
    pub const fn requires(self) -> &'static [MemoryId] {
        match self {
            Self::NearestLivingEntities => &[
                MemoryId::NearestLivingEntities,
                MemoryId::NearestVisibleLivingEntities,
            ],
            Self::HurtBy => &[MemoryId::HurtBy, MemoryId::HurtByEntity],
            Self::FoodTemptations | Self::FrogTemptations | Self::NautilusTemptations => {
                &[MemoryId::TemptingPlayer]
            }
            Self::NearestAdult | Self::NearestAdultAnyType => &[
                MemoryId::NearestVisibleAdult,
                MemoryId::NearestVisibleLivingEntities,
            ],
            Self::Mob(_) => &[MemoryId::NearestLivingEntities],
            Self::NearestPlayers => super::sensors::players::REQUIRES,
            Self::NearestItems => super::sensors::items::REQUIRES,
            Self::HoglinSpecific => super::sensors::hoglin::REQUIRES,
            Self::PiglinSpecific => super::sensors::piglin::REQUIRES,
            Self::PiglinBruteSpecific => super::sensors::piglin::BRUTE_REQUIRES,
            Self::FrogAttackables => super::sensors::frog::ATTACKABLES_REQUIRES,
            Self::IsInWater => &[MemoryId::IsInWater],
            Self::NearestBed => &[MemoryId::NearestBed],
            Self::VillagerHostiles => &[
                MemoryId::NearestHostile,
                MemoryId::NearestVisibleLivingEntities,
            ],
            Self::VillagerBabies => &[MemoryId::VisibleVillagerBabies],
            Self::SecondaryPois => &[MemoryId::SecondaryJobSite],
            Self::GolemDetected => &[
                MemoryId::NearestLivingEntities,
                MemoryId::GolemDetectedRecently,
            ],
            Self::AxolotlAttackables => {
                crate::entity::mob::kinds::axolotl::ai::ATTACKABLES_REQUIRES
            }
            Self::BreezeAttackEntity => super::sensors::breeze::REQUIRES,
            Self::WardenEntity => crate::entity::mob::kinds::warden_sensors::REQUIRES,
        }
    }
}

/// A mob's own sensor (`MobSensor`): its predicates come from the species.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobSensorKind {
    /// The armadillo's scare detection: scan rate 5, sets `danger_detected_recently` for 80
    /// ticks.
    ArmadilloScareDetected,
}

impl MobSensorKind {
    /// The scan rate.
    pub const fn scan_rate(self) -> i32 {
        match self {
            Self::ArmadilloScareDetected => 5,
        }
    }

    /// The memory set when a mob is detected, and its time to live.
    pub const fn sets(self) -> (MemoryId, i64) {
        match self {
            Self::ArmadilloScareDetected => (MemoryId::DangerDetectedRecently, 80),
        }
    }

    /// `readyTest`. The armadillo's `canStayRolledUp`: not panicking, not in water, carrying
    /// no passenger. Lava and riding are not tracked yet and count as false.
    pub fn ready(self, cx: &mut AiCx<'_, '_>, memories: &Memories) -> bool {
        match self {
            Self::ArmadilloScareDetected => {
                let base = cx.mob.base();
                !memories.has(MemoryId::IsPanicking)
                    && !base.physics.in_water
                    && base.passengers.is_empty()
            }
        }
    }

    /// `mobTest` for one nearby entity.
    pub fn detects(self, cx: &mut AiCx<'_, '_>, entity: EntityRef) -> bool {
        match self {
            Self::ArmadilloScareDetected => cx
                .mob
                .living(entity)
                .is_some_and(|facts| kinds::armadillo::is_scary(cx.mob, &facts)),
        }
    }
}

/// One sensor of a brain with its countdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sensor {
    /// The sensor type.
    pub kind: SensorKind,
    /// `timeToTick`.
    pub time_to_tick: i64,
    /// M11e BA: the villager bed search's per-sensor fields (`batchCache`, `triedCount`,
    /// `lastUpdate`); unused by every other sensor.
    pub bed_search: BedSearch,
}

/// `NearestBedSensor`'s per-instance state (M11e BA): the batch cache of positions with
/// their expiry times, how many were tried this scan and the last update time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BedSearch {
    /// `Long2LongMap batchCache`: position keys with their expiry.
    pub cache: Vec<(i64, i64)>,
    /// `triedCount`.
    pub tried: i32,
    /// `lastUpdate`.
    pub last_update: i64,
}

impl BedSearch {
    /// `batchCache.containsKey`.
    pub fn contains(&self, key: i64) -> bool {
        self.cache.iter().any(|&(cached, _)| cached == key)
    }

    /// `batchCache.put`.
    pub fn put(&mut self, key: i64, expiry: i64) {
        if let Some(entry) = self.cache.iter_mut().find(|(cached, _)| *cached == key) {
            entry.1 = expiry;
        } else {
            self.cache.push((key, expiry));
        }
    }

    /// `long2LongEntrySet().removeIf(entry -> entry.getLongValue() < lastUpdate)`.
    pub fn remove_expired(&mut self, now: i64) {
        self.cache.retain(|&(_, expiry)| expiry >= now);
    }
}

impl Sensor {
    /// A sensor with its first delay drawn from `e` (`randomlyDelayStart`).
    pub fn new(kind: SensorKind, e: &mut JavaRandom) -> Self {
        Self {
            kind,
            time_to_tick: i64::from(e.next_int(kind.scan_rate())),
            bed_search: BedSearch::default(),
        }
    }

    /// Counts down one brain tick; whether the sensor fires (it then waits a full scan rate).
    pub fn advance(&mut self) -> bool {
        self.time_to_tick -= 1;
        if self.time_to_tick <= 0 {
            self.time_to_tick = i64::from(self.kind.scan_rate());
            true
        } else {
            false
        }
    }

    /// `Sensor.tick`: counts down and scans when due.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
        if self.advance() {
            scan_with(self.kind, &mut self.bed_search, cx, memories);
        }
    }
}

/// `doTick` of a sensor of type `kind` (without per-sensor state: a fresh bed search).
pub fn scan(kind: SensorKind, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let mut bed_search = BedSearch::default();
    scan_with(kind, &mut bed_search, cx, memories);
}

/// `doTick` of a sensor of type `kind`, with the villager bed search's state.
pub fn scan_with(
    kind: SensorKind,
    bed_search: &mut BedSearch,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) {
    match kind {
        SensorKind::NearestLivingEntities => nearest_living(cx, memories),
        SensorKind::HurtBy => hurt_by(cx, memories),
        SensorKind::FoodTemptations => temptations(cx, memories, TemptationKind::Animal),
        SensorKind::NearestAdult => nearest_adult(cx, memories),
        SensorKind::NearestAdultAnyType => nearest_adult_any_type(cx, memories),
        SensorKind::Mob(kind) => mob_sensor(kind, cx, memories),
        SensorKind::NearestPlayers => super::sensors::players::scan(cx, memories),
        SensorKind::NearestItems => super::sensors::items::scan(cx, memories),
        SensorKind::HoglinSpecific => super::sensors::hoglin::scan(cx, memories),
        SensorKind::PiglinSpecific => super::sensors::piglin::scan(cx, memories),
        SensorKind::PiglinBruteSpecific => super::sensors::piglin::scan_brute(cx, memories),
        SensorKind::FrogAttackables => super::sensors::frog::scan_attackables(cx, memories),
        SensorKind::NearestBed => super::sensors::villager::scan_bed(bed_search, cx, memories),
        SensorKind::VillagerHostiles
        | SensorKind::VillagerBabies
        | SensorKind::SecondaryPois
        | SensorKind::GolemDetected => {
            super::sensors::villager::scan(kind, cx, memories);
        }
        // `TemptingSensor(FrogAi.getTemptations())`: the `#minecraft:frog_food` item tag (the
        // frog's and the tadpole's temptation).
        SensorKind::FrogTemptations => temptations(cx, memories, TemptationKind::Frog),
        // `TemptingSensor(NautilusAi.getTemptations())`: the `#minecraft:nautilus_food` tag.
        SensorKind::NautilusTemptations => temptations(cx, memories, TemptationKind::Nautilus),
        SensorKind::IsInWater => {
            memories.set_optional(
                MemoryId::IsInWater,
                cx.mob
                    .base()
                    .physics
                    .in_water
                    .then_some(MemoryValue::Bool(true)),
            );
        }
        SensorKind::AxolotlAttackables => {
            crate::entity::mob::kinds::axolotl::ai::scan_attackables(cx, memories);
        }
        SensorKind::BreezeAttackEntity => super::sensors::breeze::scan(cx, memories),
        SensorKind::WardenEntity => {
            crate::entity::mob::kinds::warden_sensors::scan(cx, memories);
        }
    }
}

/// `NearestLivingEntitySensor`: the alive living entities other than the mob in its box
/// inflated by the follow range, stable-sorted by squared distance.
pub(crate) fn nearest_living(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let range = cx.mob.attribute(FOLLOW_RANGE);
    let base = cx.mob.base();
    let pos = base.pos;
    let b = base.bounding_box();
    let aabb = [
        b[0] - range,
        b[1] - range,
        b[2] - range,
        b[3] + range,
        b[4] + range,
        b[5] + range,
    ];
    let me = EntityRef::Stored(cx.mob.id);
    let mut found = cx
        .mob
        .living_in(&aabb, &mut |facts| facts.entity != me && facts.alive);
    found.sort_by(|a, b| distance_sqr(pos, a.pos).total_cmp(&distance_sqr(pos, b.pos)));
    let entities: Vec<EntityRef> = found.iter().map(|facts| facts.entity).collect();
    memories.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(entities.clone())),
    );
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(entities),
    );
}

/// `HurtBySensor`.
fn hurt_by(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let now = cx.mob.game_time();
    let source = cx
        .mob
        .mob()
        .living
        .last_damage
        .as_ref()
        .filter(|(_, stamp)| now - stamp <= DAMAGE_SOURCE_TIMEOUT)
        .map(|(source, _)| source.clone());
    if let Some(source) = source {
        let causing = source.causing;
        memories.set(MemoryId::HurtBy, MemoryValue::Damage(source));
        if let Some(entity) = causing.filter(|&entity| cx.mob.living(entity).is_some()) {
            memories.set(MemoryId::HurtByEntity, MemoryValue::Entity(entity));
        }
    } else {
        memories.erase(MemoryId::HurtBy);
    }
    if let Some(entity) = memories.entity(MemoryId::HurtByEntity)
        && !cx.mob.living(entity).is_some_and(|facts| facts.alive)
    {
        memories.erase(MemoryId::HurtByEntity);
    }
}

/// Which food a `TemptingSensor` tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TemptationKind {
    /// `forAnimal()`: the mob's own `isFood`.
    Animal,
    /// `FrogAi.getTemptations()`: the frog food item tag.
    Frog,
    /// `NautilusAi.getTemptations()`: the nautilus food item tag.
    Nautilus,
}

/// `TemptingSensor`: the nearest non-spectator player within the tempt range (no line of
/// sight needed) holding the tested food in either hand.
fn temptations(cx: &mut AiCx<'_, '_>, memories: &mut Memories, kind: TemptationKind) {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla casts the range to float"
    )]
    let range = f64::from(cx.mob.attribute(TEMPT_RANGE) as f32);
    let conditions = TargetingConditions::non_combat()
        .ignore_line_of_sight()
        .range(range);
    let type_id = cx.mob.type_id();
    let base = cx.mob.base();
    let pos = base.pos;
    let b = base.bounding_box();
    // `max(range * visibility, 2)` bounds every candidate's distance; visibility is at most 1.
    let reach = range.max(2.0) + 1.0;
    let aabb = [
        b[0] - reach,
        b[1] - reach,
        b[2] - reach,
        b[3] + reach,
        b[4] + reach,
        b[5] + reach,
    ];
    let mut players = cx.mob.living_in(&aabb, &mut |facts| {
        facts.is_player
            && !facts.spectator
            && facts.hands.iter().any(|&item| match kind {
                TemptationKind::Animal => kinds::is_food(type_id, item),
                TemptationKind::Frog => kinds::frog::is_food(item),
                TemptationKind::Nautilus => kinds::abstract_nautilus::is_food(item),
            })
    });
    players.retain(|facts| conditions.test(cx.mob, None, facts));
    players.sort_by(|a, b| distance_sqr(pos, a.pos).total_cmp(&distance_sqr(pos, b.pos)));
    memories.set_optional(
        MemoryId::TemptingPlayer,
        players
            .first()
            .map(|facts| MemoryValue::Entity(facts.entity)),
    );
}

/// `AdultSensor`: the nearest visible adult of the mob's own type.
fn nearest_adult(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    if !memories.has(MemoryId::NearestVisibleLivingEntities) {
        return;
    }
    let type_id = cx.mob.type_id();
    let adult = memories.find_visible(cx, &mut |facts| facts.type_id == type_id && !facts.baby);
    memories.set_optional(
        MemoryId::NearestVisibleAdult,
        adult.map(|facts| MemoryValue::Entity(facts.entity)),
    );
}

/// `AdultSensorAnyType` (M11d HG): the nearest visible adult, whatever its type (a player
/// included).
fn nearest_adult_any_type(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    if !memories.has(MemoryId::NearestVisibleLivingEntities) {
        return;
    }
    let adult = memories.find_visible(cx, &mut |facts| !facts.baby);
    memories.set_optional(
        MemoryId::NearestVisibleAdult,
        adult.map(|facts| MemoryValue::Entity(facts.entity)),
    );
}

/// `MobSensor`: clears its memory when not ready, else sets it (with its time to live) when
/// any nearby living entity passes the test (list order, first match wins).
fn mob_sensor(kind: MobSensorKind, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let (memory, ttl) = kind.sets();
    if !kind.ready(cx, memories) {
        memories.erase(memory);
        return;
    }
    let Some(MemoryValue::Entities(nearby)) = memories.get(MemoryId::NearestLivingEntities) else {
        return;
    };
    let nearby = nearby.clone();
    if nearby.into_iter().any(|entity| kind.detects(cx, entity)) {
        memories.set_with_expiry(memory, MemoryValue::Bool(true), ttl);
    }
}

fn distance_sqr(a: plank_types::Vec3, b: plank_types::Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}
