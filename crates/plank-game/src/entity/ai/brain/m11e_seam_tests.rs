//! Tests of the M11e sensor registry reservation.

use super::activity::Activity;
use super::behaviors::villager::VillagerBehavior;
use super::memory::MemoryId;
use super::sensor::SensorKind;
use super::villager::{ADULT_SCHEDULE, BABY_SCHEDULE, neutral_spec};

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

#[test]
fn m11e_seam_villager_behavior_names_are_unique_and_dispatched() {
    let mut names = std::collections::HashSet::new();
    for &kind in VillagerBehavior::ALL {
        assert!(names.insert(kind.name()));
        let super::behavior::BehaviorNode::OneShot(node) = kind.node() else {
            panic!("reserved villager behavior is not dispatched");
        };
        assert_eq!(node.java_name(), kind.name());
    }
    assert_eq!(names.len(), 38);
}

#[test]
fn m11e_seam_villager_specs_and_schedules() {
    let adult = neutral_spec(false);
    let baby = neutral_spec(true);
    assert_eq!(adult.sensors.len(), 9);
    assert_eq!(adult.core, Activity::Core);
    assert_eq!(adult.default, Activity::Idle);
    assert!(
        adult
            .activities
            .iter()
            .any(|a| a.activity == Activity::Work)
    );
    assert!(
        !adult
            .activities
            .iter()
            .any(|a| a.activity == Activity::Play)
    );
    assert!(baby.activities.iter().any(|a| a.activity == Activity::Play));
    assert!(!baby.activities.iter().any(|a| a.activity == Activity::Work));
    assert_eq!(ADULT_SCHEDULE[1], (2000, Activity::Work));
    assert_eq!(BABY_SCHEDULE[1], (3000, Activity::Play));
}

#[test]
fn m11e_seam_reserved_behaviors_do_not_draw_or_mutate_memories() {
    use crate::entity::ai::control::{JumpControl, LookControl, MoveControl};
    use crate::entity::ai::sensing::Sensing;
    use crate::entity::ai::{AiCx, RecordingNavigator};
    use crate::entity::mob::MobCtx;
    use crate::entity::players::NoPlayers;
    use crate::world::memory::MemoryWorld;
    use plank_types::Vec3;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, 0.5));
    let mut players = NoPlayers;
    let mut mob = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let mut nav = RecordingNavigator::default();
    let mut moves = MoveControl::default();
    let mut look = LookControl::default();
    let mut jump = JumpControl::default();
    let mut sensing = Sensing::default();
    let mut cx = AiCx {
        mob: &mut mob,
        nav: &mut nav,
        moves: &mut moves,
        look: &mut look,
        jump: &mut jump,
        sensing: &mut sensing,
    };
    let mut e = cx.mob.e().clone();
    let mut g = cx.mob.g().clone();
    let mut memories = super::memory::Memories::default();
    let original = memories.clone();
    for &kind in VillagerBehavior::ALL {
        assert!(!kind.trigger(&mut cx, &mut memories, 0), "{}", kind.name());
    }
    assert_eq!(memories, original);
    assert_eq!(cx.mob.e().next_int(10000), e.next_int(10000));
    assert_eq!(cx.mob.g().next_int(10000), g.next_int(10000));
}
