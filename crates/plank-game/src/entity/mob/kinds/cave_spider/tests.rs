//! CS's cave spider tests: the poisonous bite by difficulty and the poison-immune victims.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_types::Vec3;

use super::poison_seconds;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::attack::do_hurt_target;
use crate::entity::{EntityKind, EntityRef};
use crate::world::BlockWorld;

fn poison() -> u32 {
    u32::from(plank_data::effects::mob_effect_id("minecraft:poison").unwrap())
}

/// The poison on the victim after one bite on `difficulty`, if any.
fn bite(victim: &str, difficulty: i32) -> Option<(i32, i32)> {
    let mut h = Harness::new("minecraft:cave_spider", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = difficulty;
    let id = h.world.add_mob(victim, Vec3::new(1.0, 64.0, 0.5));
    assert!(h.mob(|cx| do_hurt_target(cx, EntityRef::Stored(id))));
    let entity = h.world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    mob.living
        .effects
        .get(poison())
        .map(|instance| (instance.duration, instance.amplifier))
}

/// 7 seconds on normal, 15 on hard, none on easy or peaceful.
#[test]
fn bite_poisons_by_difficulty() {
    assert_eq!([0, 1, 2, 3].map(poison_seconds), [0, 0, 7, 15]);
    assert_eq!(bite("minecraft:cow", 2), Some((140, 0)));
    assert_eq!(bite("minecraft:cow", 3), Some((300, 0)));
    assert_eq!(bite("minecraft:cow", 1), None);
}

/// A spider bitten keeps no poison (it cannot be affected).
#[test]
fn spiders_resist_the_bite() {
    assert_eq!(bite("minecraft:spider", 3), None);
}
