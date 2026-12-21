//! Area effect clouds (M10b design B25; package PT): the wait, the shrink, the applications
//! every 5 ticks with the reapplication delay, the removals and the codec.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::components::potion::PotionContents;
use plank_items::registry::Ref;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::nbt::{self, Decoded};
use crate::entity::players::{PlayerChange, PlayerHit, PlayerLiving};
use crate::entity::tick_entities;
use crate::living::damage::HurtOutcome;
use crate::world::PlayerFacts;
use crate::world::memory::{MemoryPlayers, MemoryWorld};

/// [`MemoryPlayers`] recording the changes asked, with the cloud's age at the time.
struct Recording {
    inner: MemoryPlayers,
    cloud: i32,
    log: Vec<(i32, i32, PlayerChange)>,
}

impl PlayerPort for Recording {
    fn living(&self, player: i32) -> Option<PlayerLiving> {
        self.inner.living(player)
    }

    fn hurt(&mut self, world: &mut dyn BlockWorld, player: i32, hit: &PlayerHit) -> HurtOutcome {
        self.inner.hurt(world, player, hit)
    }

    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
        let age = world
            .context_ref()
            .entities
            .get(self.cloud)
            .map_or(-1, |e| e.base.tick_count);
        self.log.push((age, player, change.clone()));
        self.inner.apply(world, player, change);
    }
}

fn new_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world
}

fn lingering(potion: &str) -> ItemStack {
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:lingering_potion").unwrap(), 1);
    stack.set(
        ComponentType::POTION_CONTENTS,
        ComponentValue::PotionContents(Arc::new(PotionContents {
            potion: Some(Ref::from_name(potion).unwrap()),
            ..PotionContents::default()
        })),
    );
    stack
}

fn phase(world: &mut MemoryWorld, port: &mut Recording) {
    let server_tick = world.context_ref().entities.activation.server_tick() + 1;
    world
        .context()
        .entities
        .activation
        .set_server_tick(server_tick);
    tick_entities(world, port);
}

fn cloud(world: &MemoryWorld, id: i32) -> Option<(&EntityBase, &AreaEffectCloud)> {
    match world.context_ref().entities.get(id)? {
        Entity {
            base,
            kind: EntityKind::AreaEffectCloud(cloud),
        } => Some((base, cloud)),
        _ => None,
    }
}

/// Paper's `AreaEffectCloud.serverTick` patch: the apply event collects every target
/// within the radius of the scan's start, and every collected target is applied even after
/// `radius_on_use` shrank the radius below it; once the radius falls under 0.5 the cloud is
/// discarded and the pass returns at once (vanilla re-checks each candidate instead).
#[test]
fn a_shrinking_cloud_applies_to_every_collected_target() {
    let mut world = new_world();
    // Two players inside the initial radius 3, neither within 0.5 of the centre.
    world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 2.5)));
    world.add_player(PlayerFacts::standing(6, Vec3::new(0.5, 64.0, 3.0)));
    let id = spawn_from_potion(
        &mut world,
        Vec3::new(0.5, 64.0, 0.5),
        None,
        &lingering("minecraft:strength"),
    )
    .unwrap();
    let EntityKind::AreaEffectCloud(record) = &mut world
        .context()
        .entities
        .get_mut(id)
        .expect("the cloud")
        .kind
    else {
        unreachable!()
    };
    record.wait_time = 0;
    record.radius_per_tick = 0.0;
    record.radius_on_use = -2.5;
    let mut port = Recording {
        inner: world.memory_players().clone(),
        cloud: id,
        log: Vec::new(),
    };
    // The application runs every 5 ticks of age; the first pass is at age 5.
    for _ in 0..5 {
        phase(&mut world, &mut port);
    }
    // Both collected players got the effect: the first shrink (3 -> 0.5) does not spare the
    // second, whose own shrink takes the radius below 0.5, discarding the cloud.
    assert_eq!(port.log.len(), 2, "{:?}", port.log);
    assert!(
        cloud(&world, id).is_none(),
        "discarded after the second shrink"
    );
}

/// B25 (X1 S11): a strength cloud on a player waits until age 10, shrinks by 0.005 a tick from
/// then, applies at age 10 (strength 900 = 3600 × 0.25) and again at 30 (the reapplication
/// delay 20, checked every 5 ticks), each application taking 0.5 off the radius: 2.495 at age
/// 10, 2.49 at 11.
#[test]
fn cloud_wait_shrink_every_5_reapply_20() {
    let mut world = new_world();
    world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5)));
    let id = spawn_from_potion(
        &mut world,
        Vec3::new(1.0, 64.0, 0.5),
        Some(5),
        &lingering("minecraft:strength"),
    )
    .unwrap();
    let mut port = Recording {
        inner: world.memory_players().clone(),
        cloud: id,
        log: Vec::new(),
    };
    let strength = u32::from(plank_data::effects::mob_effect_id("minecraft:strength").unwrap());
    let mut radii = Vec::new();
    for _ in 0..35 {
        phase(&mut world, &mut port);
        let (base, cloud) = cloud(&world, id).unwrap();
        radii.push((base.tick_count, cloud.radius, base.width));
    }
    for &(age, radius, width) in &radii[..9] {
        assert_eq!((radius, width), (3.0, 6.0), "waiting at age {age}");
    }
    let at = |age: i32| radii.iter().find(|r| r.0 == age).unwrap().1;
    assert!((at(10) - 2.495).abs() < 1e-6, "{}", at(10));
    assert!((at(11) - 2.49).abs() < 1e-6, "{}", at(11));
    assert!((at(30) - (2.495 - 0.1 - 0.5)).abs() < 1e-5, "{}", at(30));
    let (_, _, width) = radii[radii.len() - 1];
    assert_eq!(width, at(35) * 2.0);
    let applications: Vec<(i32, i32, i32)> = port
        .log
        .iter()
        .map(|(age, player, change)| match change {
            PlayerChange::AddEffect { effect, source } => {
                assert_eq!(effect.effect, strength);
                assert_eq!(*source, Some(EntityRef::Stored(id)));
                (*age, *player, effect.duration)
            }
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(applications, [(10, 5, 900), (30, 5, 900)]);
}

/// B25: a cloud is removed when its radius would drop below 0.5 (per tick or per use) and once
/// `age − wait ≥ duration`; an infinite duration never ends by age.
#[test]
fn cloud_removed_by_radius_or_age() {
    let make = |world: &mut MemoryWorld, edit: &dyn Fn(&mut AreaEffectCloud)| {
        let id = spawn_from_potion(
            world,
            Vec3::new(0.5, 64.0, 0.5),
            None,
            &lingering("minecraft:swiftness"),
        )
        .unwrap();
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::AreaEffectCloud(cloud) = &mut entity.kind else {
            unreachable!();
        };
        edit(cloud);
        id
    };
    let run = |world: &mut MemoryWorld, id: i32| {
        let mut port = Recording {
            inner: world.memory_players().clone(),
            cloud: id,
            log: Vec::new(),
        };
        for tick in 1..=50 {
            phase(world, &mut port);
            if cloud(world, id).is_none() {
                return Some(tick);
            }
        }
        None
    };

    // Per tick: 0.6 − 0.2 < 0.5 on the first tick past the wait.
    let mut w = new_world();
    w.add_player(PlayerFacts::standing(9, Vec3::new(30.5, 64.0, 0.5)));
    let id = make(&mut w, &|c| {
        c.radius = 0.6;
        c.radius_per_tick = -0.2;
        c.wait_time = 0;
    });
    assert_eq!(run(&mut w, id), Some(1));

    // By age: duration 5 after a wait of 2 ends at age 7.
    let mut w = new_world();
    w.add_player(PlayerFacts::standing(9, Vec3::new(30.5, 64.0, 0.5)));
    let id = make(&mut w, &|c| {
        c.duration = 5;
        c.wait_time = 2;
        c.radius_per_tick = 0.0;
    });
    assert_eq!(run(&mut w, id), Some(7));

    // Infinite: never by age.
    let mut w = new_world();
    w.add_player(PlayerFacts::standing(9, Vec3::new(30.5, 64.0, 0.5)));
    let id = make(&mut w, &|c| {
        c.duration = INFINITE_DURATION;
        c.wait_time = 0;
        c.radius_per_tick = 0.0;
    });
    assert_eq!(run(&mut w, id), None);

    // Per use: a player inside at age 10 takes the radius from 3 − 0.005 to below 0.5.
    let mut w = new_world();
    w.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5)));
    let id = make(&mut w, &|c| c.radius_on_use = -2.6);
    assert_eq!(run(&mut w, id), Some(10));

    // Duration on use: 600 − 600 at the first application.
    let mut w = new_world();
    w.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5)));
    let id = make(&mut w, &|c| {
        c.radius_on_use = 0.0;
        c.duration_on_use = -600;
    });
    assert_eq!(run(&mut w, id), Some(10));
}

/// B14: the cloud's keys in vanilla's order round-trip with Paper's keys kept; `Age` is the
/// tick count; missing keys read as vanilla's defaults (infinite duration, wait 20, radius 3).
#[test]
fn cloud_nbt_round_trip() {
    let mut stored = Compound::new();
    stored.insert("id", Tag::String("minecraft:area_effect_cloud".to_owned()));
    stored.insert(
        "Pos",
        Tag::List(vec![Tag::Double(1.5), Tag::Double(64.0), Tag::Double(0.5)]),
    );
    stored.insert("Age", Tag::Int(12));
    stored.insert("Duration", Tag::Int(600));
    stored.insert("WaitTime", Tag::Int(10));
    stored.insert("ReapplicationDelay", Tag::Int(20));
    stored.insert("DurationOnUse", Tag::Int(-3));
    stored.insert("RadiusOnUse", Tag::Float(-0.5));
    stored.insert("RadiusPerTick", Tag::Float(-0.005));
    stored.insert("Radius", Tag::Float(2.5));
    let mut particle = Compound::new();
    particle.insert("type", Tag::String("minecraft:flame".to_owned()));
    stored.insert("custom_particle", Tag::Compound(particle));
    stored.insert("Owner", Tag::IntArray(vec![1, 2, 3, 4]));
    let contents = PotionContents {
        potion: Some(Ref::from_name("minecraft:strength").unwrap()),
        ..PotionContents::default()
    };
    stored.insert(
        "potion_contents",
        contents.encode(&plank_items::ops::NbtOps).unwrap(),
    );
    stored.insert("potion_duration_scale", Tag::Float(0.25));
    stored.insert("Paper.Origin", Tag::String("kept".to_owned()));

    let Decoded::Record(record) = nbt::decode(&stored) else {
        panic!("a cloud decodes into a record");
    };
    assert_eq!(record.base.tick_count, 12);
    assert_eq!(record.base.width, 5.0);
    let EntityKind::AreaEffectCloud(cloud) = &record.kind else {
        panic!("a cloud");
    };
    assert_eq!(cloud.owner, Some((1 << 96) | (2 << 64) | (3 << 32) | 4));
    assert_eq!(cloud.contents(), contents);
    let encoded = nbt::encode(&record).unwrap();
    for (key, value) in stored.iter() {
        if key != "id" && key != "Pos" {
            assert_eq!(encoded.get(key), Some(value), "{key}");
        }
    }
    let own: Vec<&str> = encoded
        .iter()
        .map(|(key, _)| key)
        .filter(|key| CLOUD_KEYS.contains(key))
        .collect();
    assert_eq!(own, CLOUD_KEYS, "vanilla's order");

    // Defaults.
    let mut bare = Compound::new();
    bare.insert("id", Tag::String("minecraft:area_effect_cloud".to_owned()));
    bare.insert(
        "Pos",
        Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
    );
    let Decoded::Record(record) = nbt::decode(&bare) else {
        panic!("a cloud");
    };
    let EntityKind::AreaEffectCloud(cloud) = &record.kind else {
        panic!("a cloud");
    };
    assert_eq!(
        (
            cloud.duration,
            cloud.wait_time,
            cloud.reapplication_delay,
            cloud.radius
        ),
        (-1, 20, 20, 3.0)
    );
    assert_eq!(record.base.width, 6.0);
    let encoded = nbt::encode(&record).unwrap();
    for key in [
        "custom_particle",
        "Owner",
        "potion_contents",
        "potion_duration_scale",
    ] {
        assert!(encoded.get(key).is_none(), "{key}");
    }
    assert_eq!(encoded.get("Duration"), Some(&Tag::Int(-1)));
}

/// MV-C: 26.4's `AreaEffectCloud` overrides `doWaterSplashEffect` to do nothing, so a cloud
/// entering water plays no splash sound; 26.3 inherits `Entity`'s.
#[test]
fn mv_c_cloud_entering_water_splashes_only_in_26_3() {
    use plank_data::{GameVersion, game_data};
    let run = || {
        let mut world = new_world();
        world.put(
            BlockPos::new(0, 0, 0),
            plank_data::blocks::default_state("minecraft:water").unwrap(),
        );
        let id = spawn_from_potion(
            &mut world,
            Vec3::new(0.5, 0.5, 0.5),
            None,
            &lingering("minecraft:swiftness"),
        )
        .unwrap();
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .tick_count = 5;
        let mut port = world.memory_players().clone();
        tick(&mut world, &mut port, id);
        world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .filter(|event| matches!(event, crate::entity::events::EntityEvent::Sound { .. }))
            .count()
    };
    assert_eq!(run(), 1);
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(run(), 0);
    });
}
