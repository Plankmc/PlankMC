//! BA: the villager sensors (M11e). [`scan`] dispatches the four stateless ones and
//! [`scan_bed`] the bed search (whose per-sensor cache the brain keeps).
//!
//! Source (26.3): `ai/sensing/{VillagerHostilesSensor,VillagerBabiesSensor,
//! SecondaryPoiSensor,GolemSensor,NearestBedSensor}.java`; see `dev-notes/m11e/notes/ba.md`.

use plank_types::BlockPos;

use super::super::memory::{Memories, MemoryId, MemoryValue};
use super::super::sensor::{BedSearch, SensorKind};
use crate::entity::ai::AiCx;
use crate::loot::random::RandomSource;
use crate::village::poi::{Occupancy, PoiKind};

/// `VillagerHostilesSensor.ACCEPTABLE_DISTANCE_FROM_HOSTILES`: the entity type and the
/// distance within which it scares a villager.
pub const HOSTILES: &[(&str, f32)] = &[
    ("minecraft:drowned", 8.0),
    ("minecraft:evoker", 12.0),
    ("minecraft:frostbite", 8.0),
    ("minecraft:husk", 8.0),
    ("minecraft:illusioner", 12.0),
    ("minecraft:pillager", 15.0),
    ("minecraft:ravager", 12.0),
    ("minecraft:vex", 8.0),
    ("minecraft:vindicator", 10.0),
    ("minecraft:zoglin", 10.0),
    ("minecraft:zombie", 8.0),
    ("minecraft:zombie_villager", 8.0),
];

/// `GolemSensor.MEMORY_TIME_TO_LIVE`.
pub const GOLEM_MEMORY_TTL: i64 = 599;

/// The stateless villager sensors: hostiles, babies, secondary POIs and golems.
pub fn scan(kind: SensorKind, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    match kind {
        SensorKind::VillagerHostiles => villager_hostiles(cx, memories),
        SensorKind::VillagerBabies => villager_babies(cx, memories),
        SensorKind::SecondaryPois => secondary_pois(cx, memories),
        SensorKind::GolemDetected => golem_detected(cx, memories),
        _ => {}
    }
}

/// `NearestBedSensor`: a baby's search for a reachable home, through the batch cache.
pub fn scan_bed(home_search: &mut BedSearch, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    if !cx.mob.mob().is_baby() {
        return;
    }
    home_search.tried = 0;
    let scan_delay = cx.mob.world.context().random.next_int_bounded(20);
    home_search.last_update = cx.mob.game_time() + i64::from(scan_delay);
    let standing_block = cx.mob.base().block_pos();
    let scan_stamp = home_search.last_update;
    // Cached beds are skipped without counting; the fifth fresh bed counts
    // but is neither cached nor offered to the path search.
    let mut consider_bed = |candidate_bed: BlockPos| {
        let bed_key = candidate_bed.pack();
        if home_search.contains(bed_key) {
            return false;
        }
        home_search.tried += 1;
        if home_search.tried >= 5 {
            return false;
        }
        home_search.put(bed_key, scan_stamp + 40);
        true
    };
    let fresh_beds = cx.mob.world.poi_find_all_with_type(
        PoiKind::Home,
        &mut consider_bed,
        standing_block,
        48,
        Occupancy::Any,
    );
    let route_home = crate::entity::ai::brain::behaviors::villager_daily::find_path_to_pois(
        cx,
        PoiKind::Home,
        &fresh_beds,
    );
    if let Some(route) = route_home
        && route.reached
    {
        if cx.mob.world.poi_type(route.target).is_some() {
            memories.set(MemoryId::NearestBed, MemoryValue::Pos(route.target));
        }
        return;
    }
    if home_search.tried < 5 {
        home_search.remove_expired(home_search.last_update);
    }
}

/// `VillagerHostilesSensor`: the nearest visible entity of the hostile map, within its
/// acceptable distance.
fn villager_hostiles(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let pos = cx.mob.base().pos;
    let hostiles: Vec<(i32, f32)> = HOSTILES
        .iter()
        .filter_map(|&(name, distance)| {
            crate::entity::types::type_id(name).map(|id| (id, distance))
        })
        .collect();
    let found = memories.find_visible(cx, &mut |facts| {
        hostiles.iter().any(|&(type_id, distance)| {
            facts.type_id == type_id
                && distance_sqr(facts.pos, pos) <= f64::from(distance * distance)
        })
    });
    memories.set_optional(
        MemoryId::NearestHostile,
        found.map(|facts| MemoryValue::Entity(facts.entity)),
    );
}

/// `VillagerBabiesSensor`: every visible baby villager, nearest first.
fn villager_babies(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let villager = crate::entity::types::type_id("minecraft:villager");
    let babies = memories.find_all_visible(cx, &mut |facts| {
        facts.baby && Some(facts.type_id) == villager
    });
    memories.set(
        MemoryId::VisibleVillagerBabies,
        MemoryValue::Entities(babies.iter().map(|facts| facts.entity).collect()),
    );
}

/// `SecondaryPoiSensor`: the profession's secondary POI blocks around the villager (a
/// 9x5x9 box, x then y then z), as global positions.
fn secondary_pois(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let Some(villager) = crate::entity::mob::kinds::villager::state(cx.mob.mob()) else {
        return;
    };
    let secondary =
        crate::entity::mob::kinds::villager::data::profession_metadata(villager.data.profession)
            .secondary_poi;
    let dimension = cx.mob.world.context_ref().environment.dimension.to_owned();
    let center = cx.mob.base().block_pos();
    let mut sites: Vec<(String, BlockPos)> = Vec::new();
    for x in -4..=4 {
        for y in -2..=2 {
            for z in -4..=4 {
                let pos = BlockPos::new(center.x + x, center.y + y, center.z + z);
                let state = cx.mob.world.state(pos);
                let Some(block) = plank_data::blocks::block_of_state(state) else {
                    continue;
                };
                if secondary.contains(&block.name) {
                    sites.push((dimension.clone(), pos));
                }
            }
        }
    }
    if sites.is_empty() {
        memories.erase(MemoryId::SecondaryJobSite);
    } else {
        memories.set(
            MemoryId::SecondaryJobSite,
            MemoryValue::GlobalPosList(sites),
        );
    }
}

/// `GolemSensor`: an iron golem among the nearby living entities sets the detected memory
/// for its time to live.
fn golem_detected(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let Some(MemoryValue::Entities(nearby)) = memories.get(MemoryId::NearestLivingEntities) else {
        return;
    };
    let nearby = nearby.clone();
    let golem = crate::entity::types::type_id("minecraft:iron_golem");
    let present = nearby.iter().any(|&entity| {
        cx.mob
            .living(entity)
            .is_some_and(|facts| Some(facts.type_id) == golem)
    });
    if present {
        memories.set_with_expiry(
            MemoryId::GolemDetectedRecently,
            MemoryValue::Bool(true),
            GOLEM_MEMORY_TTL,
        );
    }
}

fn distance_sqr(a: plank_types::Vec3, b: plank_types::Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::NearestVisible;
    use crate::entity::ai::test_support::Harness;
    use crate::loot::random::{LegacyRandom, RandomSource};
    use crate::world::BlockWorld;
    use plank_types::Vec3;

    fn harness() -> Harness {
        let mut h = Harness::new("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
        h.world.seed_randoms(11, 22, 33);
        h
    }

    fn set_age(h: &mut Harness, age: i32) {
        h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = age);
    }

    fn visible(entities: Vec<EntityRef>) -> MemoryValue {
        MemoryValue::Visible(NearestVisible::new(entities))
    }

    #[test]
    fn m11e_ba_villager_hostiles_picks_the_nearest_close_hostile() {
        let mut h = harness();
        let zombie = h
            .world
            .add_mob("minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
        let mut m = Memories::default();
        m.register(MemoryId::NearestHostile);
        m.register(MemoryId::NearestVisibleLivingEntities);
        m.set(
            MemoryId::NearestVisibleLivingEntities,
            visible(vec![EntityRef::Stored(zombie)]),
        );
        h.run(|cx| scan(SensorKind::VillagerHostiles, cx, &mut m));
        assert_eq!(
            m.entity(MemoryId::NearestHostile),
            Some(EntityRef::Stored(zombie))
        );
        // Nine blocks away is beyond the zombie's eight.
        h.world.context().entities.get_mut(zombie).unwrap().base.pos = Vec3::new(9.5, 64.0, 0.5);
        m.set(
            MemoryId::NearestVisibleLivingEntities,
            visible(vec![EntityRef::Stored(zombie)]),
        );
        h.run(|cx| scan(SensorKind::VillagerHostiles, cx, &mut m));
        assert_eq!(m.entity(MemoryId::NearestHostile), None);
    }

    #[test]
    fn m11e_ba_villager_babies_lists_visible_babies_only() {
        let mut h = harness();
        let baby = h
            .world
            .add_mob("minecraft:villager", Vec3::new(2.5, 64.0, 0.5));
        let adult = h
            .world
            .add_mob("minecraft:villager", Vec3::new(1.5, 64.0, 0.5));
        let Some(crate::entity::EntityKind::Mob(mob)) = h
            .world
            .context()
            .entities
            .get_mut(baby)
            .map(|e| &mut e.kind)
        else {
            panic!("not a mob");
        };
        mob.mob.ageable.as_mut().unwrap().age = -24000;
        let mut m = Memories::default();
        m.register(MemoryId::VisibleVillagerBabies);
        m.register(MemoryId::NearestVisibleLivingEntities);
        m.set(
            MemoryId::NearestVisibleLivingEntities,
            visible(vec![EntityRef::Stored(adult), EntityRef::Stored(baby)]),
        );
        h.run(|cx| scan(SensorKind::VillagerBabies, cx, &mut m));
        assert_eq!(
            m.entities(MemoryId::VisibleVillagerBabies),
            [EntityRef::Stored(baby)]
        );
    }

    #[test]
    fn m11e_ba_golem_sensor_sets_the_memory_for_599_ticks() {
        let mut h = harness();
        let golem = h
            .world
            .add_mob("minecraft:iron_golem", Vec3::new(2.5, 64.0, 0.5));
        let mut m = Memories::default();
        m.register(MemoryId::NearestLivingEntities);
        m.register(MemoryId::GolemDetectedRecently);
        m.set(
            MemoryId::NearestLivingEntities,
            MemoryValue::Entities(vec![EntityRef::Stored(golem)]),
        );
        h.run(|cx| scan(SensorKind::GolemDetected, cx, &mut m));
        assert_eq!(
            m.ttl(MemoryId::GolemDetectedRecently),
            Some(GOLEM_MEMORY_TTL)
        );
        assert_eq!(m.bool(MemoryId::GolemDetectedRecently), Some(true));
        // No golem: the memory stays as it is.
        let cow = h.world.add_mob("minecraft:cow", Vec3::new(2.5, 64.0, 2.5));
        m.set(
            MemoryId::NearestLivingEntities,
            MemoryValue::Entities(vec![EntityRef::Stored(cow)]),
        );
        h.run(|cx| scan(SensorKind::GolemDetected, cx, &mut m));
        assert!(m.has(MemoryId::GolemDetectedRecently));
    }

    #[test]
    fn m11e_ba_secondary_pois_scans_the_farmer_farmland() {
        let mut h = harness();
        let farmer =
            crate::entity::mob::kinds::villager::data::profession_id("minecraft:farmer").unwrap();
        let id = h.id;
        let Some(crate::entity::EntityKind::Mob(mob)) =
            h.world.context().entities.get_mut(id).map(|e| &mut e.kind)
        else {
            panic!("not a mob");
        };
        crate::entity::mob::kinds::villager::state_mut(mob)
            .unwrap()
            .data
            .profession = farmer;
        let farmland = plank_data::blocks::default_state("minecraft:farmland").unwrap();
        h.world.put(BlockPos::new(1, 63, 0), farmland);
        h.world.put(BlockPos::new(-1, 64, 0), farmland);
        let mut m = Memories::default();
        m.register(MemoryId::SecondaryJobSite);
        h.run(|cx| scan(SensorKind::SecondaryPois, cx, &mut m));
        let Some(MemoryValue::GlobalPosList(sites)) = m.get(MemoryId::SecondaryJobSite) else {
            panic!("no secondary sites");
        };
        assert_eq!(
            sites,
            &[
                ("minecraft:overworld".to_owned(), BlockPos::new(-1, 64, 0)),
                ("minecraft:overworld".to_owned(), BlockPos::new(1, 63, 0)),
            ]
        );
    }

    #[test]
    fn m11e_ba_bed_sensor_fires_on_its_scan_cadence() {
        use crate::entity::ai::brain::sensor::Sensor;
        use crate::util::java_random::JavaRandom;
        let mut h = harness();
        set_age(&mut h, -24000);
        let bed = BlockPos::new(3, 64, 3);
        h.world.add_poi(bed, PoiKind::Home);
        h.nav.path = Some(crate::entity::ai::path::path::Path::new(
            Vec::new(),
            bed,
            true,
        ));
        let mut m = Memories::default();
        m.register(MemoryId::NearestBed);
        let mut sensor = Sensor::new(SensorKind::NearestBed, &mut JavaRandom::new(0));
        sensor.time_to_tick = 1;
        // One level-random jitter draw per scan: a reference stream counts them.
        let mut reference = LegacyRandom::new(22);
        h.run(|cx| sensor.tick(cx, &mut m));
        reference.next_int_bounded(20);
        // Nineteen ticks are not a scan.
        for _ in 0..19 {
            h.run(|cx| sensor.tick(cx, &mut m));
        }
        assert_eq!(
            h.world.context().random.next_long(),
            reference.next_long(),
            "no draw in the nineteen ticks"
        );
        // The twentieth fires (one more jitter draw).
        h.run(|cx| sensor.tick(cx, &mut m));
        reference.next_int_bounded(20);
        assert_eq!(h.world.context().random.next_long(), reference.next_long());
    }
    #[test]
    fn m11e_ba_nearest_bed_paths_to_a_home_and_caches_it() {
        let mut h = harness();
        set_age(&mut h, -24000);
        let bed = BlockPos::new(3, 64, 3);
        h.world.add_poi(bed, PoiKind::Home);
        h.nav.path = Some(crate::entity::ai::path::path::Path::new(
            Vec::new(),
            bed,
            true,
        ));
        let mut m = Memories::default();
        m.register(MemoryId::NearestBed);
        let mut search = BedSearch::default();
        h.run(|cx| scan_bed(&mut search, cx, &mut m));
        assert_eq!(m.pos(MemoryId::NearestBed), Some(bed));
        assert_eq!(search.cache.len(), 1);
        assert_eq!(search.cache[0].0, bed.pack());
        // The jitter is one level random draw in 0..20.
        let mut reference = LegacyRandom::new(22);
        let expected = h.world.game_time() + i64::from(reference.next_int_bounded(20));
        assert_eq!(search.last_update, expected);
        // A second scan finds the bed cached: nothing is tried.
        h.run(|cx| scan_bed(&mut search, cx, &mut m));
        assert_eq!(search.tried, 0);
        // An adult does not search.
        set_age(&mut h, 0);
        h.run(|cx| scan_bed(&mut search, cx, &mut m));
        assert_eq!(search.cache.len(), 1, "the cache is untouched");
    }

    #[test]
    fn m11e_ba_bed_sensor_rejects_the_fifth_fresh_candidate_and_cleans_up_only_below_five() {
        let mut h = harness();
        set_age(&mut h, -24000);
        let mut m = Memories::default();
        m.register(MemoryId::NearestBed);
        // With few tries and no path, the expired cache entries are dropped.
        let mut search = BedSearch::default();
        search.put(123_456_789, -100);
        h.run(|cx| scan_bed(&mut search, cx, &mut m));
        assert_eq!(search.tried, 0);
        assert!(search.cache.is_empty(), "the expired entry was cleaned up");
        // Six fresh beds: the fifth candidate is counted but neither cached nor
        // returned, and with five or more tries the expired entries stay.
        for i in 0..6 {
            h.world.add_poi(BlockPos::new(3 + i, 64, 3), PoiKind::Home);
        }
        let mut search = BedSearch::default();
        search.put(123_456_789, -100);
        h.run(|cx| scan_bed(&mut search, cx, &mut m));
        assert!(
            search.tried >= 5,
            "every fresh candidate counts: {}",
            search.tried
        );
        assert_eq!(
            search.cache.len(),
            5,
            "the expired entry plus four cached candidates"
        );
        assert!(
            search.cache.iter().any(|&(key, _)| key == 123_456_789),
            "no cleanup at five or more tries"
        );
    }
}
