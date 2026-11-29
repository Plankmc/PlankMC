//! Sensors (M11a design §3.4 BR, A6.2): nearest living entities, hurt by, food
//! temptations, nearest adult and the mob-specific sensors.

/// A sensor type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorKind {
    /// `NearestLivingEntitySensor`.
    NearestLivingEntities,
    /// `HurtBySensor`.
    HurtBy,
    /// `TemptingSensor` (the food temptations).
    FoodTemptations,
    /// `AdultSensor`.
    NearestAdult,
    /// A mob's own `MobSensor`.
    Mob(MobSensorKind),
}

impl SensorKind {
    /// The sensor's scan rate in ticks.
    pub const fn scan_rate(self) -> i32 {
        20
    }
}

/// A mob's own sensor; its predicate comes from the species (CC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobSensorKind {
    /// The armadillo's scare detection.
    ArmadilloScareDetected,
}
