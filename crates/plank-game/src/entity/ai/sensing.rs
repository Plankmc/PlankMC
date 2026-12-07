//! `Sensing` (M11a design §3.3 GS, A3): the per-tick line-of-sight cache.
//!
//! The cache is cleared at the start of every active `serverAiStep` ([`Sensing::clear`]) and
//! **not** during Paper's inactive tick, so the goals evaluated there reuse the answers of the
//! last active tick.

use plank_types::Vec3;

use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use crate::world::BlockWorld;

/// `LivingEntity.hasLineOfSight`'s maximum distance.
const MAX_SIGHT: f64 = 128.0;

/// `Sensing`: who the mob saw and did not see this tick (vanilla's `seen` and `unseen` id
/// sets; ids are few, so plain vectors).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sensing {
    /// Ids seen this tick.
    pub seen: Vec<i32>,
    /// Ids not seen this tick.
    pub unseen: Vec<i32>,
}

impl Sensing {
    /// `tick`: forgets the cache.
    pub fn clear(&mut self) {
        self.seen.clear();
        self.unseen.clear();
    }

    /// `hasLineOfSight(entity)`, cached for the tick: a raycast from the mob's (x, eye y, z)
    /// to the entity's (x, eye y, z). An unknown entity is not seen (and not cached).
    pub fn has_line_of_sight(&mut self, mob: &mut MobCtx<'_>, entity: EntityRef) -> bool {
        self.cached(entity.id(), || {
            let target = mob.living(entity)?;
            let pos = mob.base().pos;
            let from = Vec3::new(pos.x, mob.eye_pos().y, pos.z);
            let to = Vec3::new(target.pos.x, target.eye_pos.y, target.pos.z);
            Some(line_of_sight(&*mob.world, from, to))
        })
    }

    /// The cache around `compute`: an answer for `id` this tick is reused; `compute` returning
    /// `None` answers false without caching.
    pub fn cached(&mut self, id: i32, compute: impl FnOnce() -> Option<bool>) -> bool {
        if self.seen.contains(&id) {
            return true;
        }
        if self.unseen.contains(&id) {
            return false;
        }
        match compute() {
            Some(true) => {
                self.seen.push(id);
                true
            }
            Some(false) => {
                self.unseen.push(id);
                false
            }
            None => false,
        }
    }
}

/// `LivingEntity.hasLineOfSight(target)` between two eye points of one level: false beyond
/// 128 blocks, else the segment must miss every block collision shape (no fluids).
pub fn line_of_sight(world: &dyn BlockWorld, from: Vec3, to: Vec3) -> bool {
    let (dx, dy, dz) = (to.x - from.x, to.y - from.y, to.z - from.z);
    if (dx * dx + dy * dy + dz * dz).sqrt() > MAX_SIGHT {
        return false;
    }
    crate::interaction::clip::clip_collider(world, from, to, false).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    #[test]
    fn cache_answers_once_per_tick() {
        let mut sensing = Sensing::default();
        let mut calls = 0;
        assert!(sensing.cached(7, || {
            calls += 1;
            Some(true)
        }));
        assert!(sensing.cached(7, || {
            calls += 1;
            Some(false)
        }));
        assert!(!sensing.cached(8, || Some(false)));
        assert!(!sensing.cached(8, || Some(true)));
        assert_eq!(calls, 1);
        sensing.clear();
        assert!(!sensing.cached(7, || Some(false)));
    }

    #[test]
    fn unknown_entity_is_not_cached() {
        let mut sensing = Sensing::default();
        assert!(!sensing.cached(3, || None));
        assert!(sensing.cached(3, || Some(true)));
    }

    #[test]
    fn walls_and_distance_block_sight() {
        let mut world = MemoryWorld::new();
        let from = Vec3::new(0.5, 65.62, 0.5);
        let to = Vec3::new(6.5, 65.62, 0.5);
        assert!(line_of_sight(&world, from, to));
        let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
        world.put(plank_types::BlockPos::new(3, 65, 0), stone);
        assert!(!line_of_sight(&world, from, to));
        // Glass has a collision shape: it blocks sight like stone.
        let glass = plank_data::blocks::default_state("minecraft:glass").expect("glass");
        world.put(plank_types::BlockPos::new(3, 65, 0), glass);
        assert!(!line_of_sight(&world, from, to));
        // Grass (no collision shape) does not.
        let grass = plank_data::blocks::default_state("minecraft:short_grass").expect("grass");
        world.put(plank_types::BlockPos::new(3, 65, 0), grass);
        assert!(line_of_sight(&world, from, to));
        // Beyond 128 blocks nothing is seen.
        let far = Vec3::new(129.0, 65.62, 0.5);
        assert!(!line_of_sight(&world, from, far));
        let near = Vec3::new(128.0, 65.62, 0.5);
        assert!(line_of_sight(&world, from, near));
    }

    /// A closed 5 x 5 plank room with a closed oak door (the siege world lab): no eye on a
    /// ring around it sees the player inside.
    #[test]
    fn a_closed_room_with_a_door_hides_the_player() {
        use plank_types::BlockPos;
        let mut world = MemoryWorld::new();
        let planks = plank_data::blocks::default_state("minecraft:oak_planks").expect("planks");
        for x in 24..=28 {
            for y in 64..=66 {
                for z in 24..=28 {
                    let inside = (25..=27).contains(&x) && (25..=27).contains(&z) && y < 66;
                    if !inside {
                        world.put(BlockPos::new(x, y, z), planks);
                    }
                }
            }
        }
        let door = |half: &str| {
            plank_data::blocks::block("minecraft:oak_door")
                .and_then(|b| {
                    b.state_with(&[
                        ("facing", "south"),
                        ("half", half),
                        ("hinge", "left"),
                        ("open", "false"),
                    ])
                })
                .expect("door")
        };
        world.put(BlockPos::new(26, 64, 28), door("lower"));
        world.put(BlockPos::new(26, 65, 28), door("upper"));
        let eye = Vec3::new(26.5, 65.62, 26.5);
        let mut seen = Vec::new();
        for step in 0..360 {
            let angle = f64::from(step).to_radians();
            for radius in [3.0, 5.0, 8.0, 11.0, 14.0] {
                let from = Vec3::new(
                    26.5 + radius * angle.cos(),
                    65.74,
                    26.5 + radius * angle.sin(),
                );
                if line_of_sight(&world, from, eye) {
                    seen.push((step, radius));
                }
            }
        }
        assert!(seen.is_empty(), "seen from {seen:?}");
    }
}
