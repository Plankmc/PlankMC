//! Tests of the M11e sensor registry reservation.

use super::memory::MemoryId;
use super::sensor::SensorKind;

#[test]
fn m11e_seam_sensor_registry() {
    let cases: &[(SensorKind, &str, i32, &[MemoryId])] = &[
        (
            SensorKind::NearestBed,
            "nearest_bed",
            20,
            &[MemoryId::NearestBed],
        ),
        (
            SensorKind::VillagerHostiles,
            "villager_hostiles",
            20,
            &[
                MemoryId::NearestHostile,
                MemoryId::NearestVisibleLivingEntities,
            ],
        ),
        (
            SensorKind::VillagerBabies,
            "villager_babies",
            20,
            &[MemoryId::VisibleVillagerBabies],
        ),
        (
            SensorKind::SecondaryPois,
            "secondary_pois",
            40,
            &[MemoryId::SecondaryJobSite],
        ),
        (
            SensorKind::GolemDetected,
            "golem_detected",
            200,
            &[
                MemoryId::NearestLivingEntities,
                MemoryId::GolemDetectedRecently,
            ],
        ),
    ];
    for &(kind, name, rate, memories) in cases {
        assert_eq!(kind.name(), name);
        assert_eq!(kind.scan_rate(), rate, "{name}");
        assert_eq!(kind.requires(), memories, "{name}");
    }
}
