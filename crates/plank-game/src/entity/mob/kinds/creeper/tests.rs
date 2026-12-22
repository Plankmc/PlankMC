//! CS's creeper tests: goals, codec, synched data, the swell and explosion with Paper's
//! events, ignition, the fall's fuse, the harmless hit and the lingering cloud.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::{interact, max_fall_distance, on_fall, set_swell_dir, tick};
use crate::entity::ai::Navigator;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::mob::species::{CreeperData, Species};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, Call, RecordingHooks};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;
const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn harness() -> Harness {
    Harness::new("minecraft:creeper", AT)
}

fn hooked(h: &mut Harness) -> Arc<RecordingHooks> {
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    hooks
}

fn data(h: &mut Harness) -> &mut CreeperData {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        EntityKind::Mob(mob) => match &mut mob.species {
            Species::Creeper(data) => data,
            _ => unreachable!(),
        },
        _ => unreachable!(),
    }
}

fn slot(h: &mut Harness, name: &str) -> Option<DataValue> {
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    let slot = index(entity.base.type_id, name).unwrap();
    entity.base.data.get(slot).cloned()
}

fn give(h: &mut Harness, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name(item).unwrap();
    h.world.set_players(vec![facts]);
}

fn mob_of(h: &mut Harness, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

/// Whether two randoms are at the same point of their sequence.
fn same(
    a: &crate::util::java_random::JavaRandom,
    b: &crate::util::java_random::JavaRandom,
) -> bool {
    let (mut a, mut b) = (a.clone(), b.clone());
    a.next_long() == b.next_long()
}

fn exploded(h: &Harness) -> Option<f32> {
    h.world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .find_map(|e| match e {
            EntityEvent::Explode(outcome) => Some(outcome.radius),
            _ => None,
        })
}

/// The goals and targets in insertion order.
#[test]
fn goals_in_insertion_order() {
    let mut h = harness();
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    let ai = mob.ai.as_deref().unwrap();
    let names = |selector: &crate::entity::ai::goal::selector::GoalSelector| {
        selector
            .goals
            .iter()
            .map(|g| (g.priority, g.goal.java_name()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&ai.goals),
        [
            (1, "FloatGoal"),
            (2, "SwellGoal"),
            (3, "AvoidEntityGoal"),
            (3, "AvoidEntityGoal"),
            (4, "MeleeAttackGoal"),
            (5, "WaterAvoidingRandomStrollGoal"),
            (6, "LookAtPlayerGoal"),
            (6, "RandomLookAroundGoal"),
        ]
    );
    assert_eq!(
        names(&ai.targets),
        [(1, "NearestAttackableTargetGoal"), (2, "HurtByTargetGoal")]
    );
    assert!(ai.navigation.can_float());
    let _ = &mut h;
}

/// The keys in vanilla's order, the short fuse and byte radius, and a loaded ignited flag
/// without the ignite event.
#[test]
fn codec_round_trip() {
    let mut species =
        Species::for_type(crate::entity::types::type_id("minecraft:creeper").unwrap());
    let mut out = Compound::new();
    species.save(&mut out);
    let keys: Vec<&str> = out.iter().map(|(k, _)| k).collect();
    assert_eq!(keys, ["powered", "Fuse", "ExplosionRadius", "ignited"]);
    assert_eq!(out.get("Fuse"), Some(&Tag::Short(30)));
    assert_eq!(out.get("ExplosionRadius"), Some(&Tag::Byte(3)));
    assert_eq!(out.get("powered"), Some(&Tag::Byte(0)));

    let mut stored = Compound::new();
    stored.insert("powered", true);
    stored.insert("Fuse", 50_i16);
    stored.insert("ExplosionRadius", 7_i8);
    stored.insert("ignited", true);
    species.load(&stored);
    let Species::Creeper(data) = &species else {
        unreachable!()
    };
    assert!(data.powered && data.ignited);
    assert_eq!((data.max_swell, data.explosion_radius), (50, 7));
    assert!(species.has_runtime_codec());
}

/// A stored creeper decodes into a simulated mob with its synched values.
#[test]
fn decoded_creeper_syncs_its_flags() {
    let type_id = crate::entity::types::type_id("minecraft:creeper").unwrap();
    let mut stored = Compound::new();
    stored.insert("id", Tag::String("minecraft:creeper".into()));
    stored.insert(
        "Pos",
        Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
    );
    stored.insert("powered", true);
    stored.insert("ignited", true);
    let mut e = crate::util::java_random::JavaRandom::new(1);
    let entity = crate::entity::mob::nbt::decode(&stored, "minecraft:creeper", type_id, &mut e)
        .expect("a simulated creeper");
    let powered = index(type_id, "DATA_IS_POWERED").unwrap();
    let ignited = index(type_id, "DATA_IS_IGNITED").unwrap();
    assert_eq!(
        entity.base.data.get(powered),
        Some(&DataValue::Boolean(true))
    );
    assert_eq!(
        entity.base.data.get(ignited),
        Some(&DataValue::Boolean(true))
    );
}

/// The swell direction defaults to −1 (unset) and is synched when it changes.
#[test]
fn swell_dir_is_synched() {
    let mut h = harness();
    assert_eq!(slot(&mut h, "DATA_SWELL_DIR"), None);
    h.mob(|cx| set_swell_dir(cx, 1));
    assert_eq!(slot(&mut h, "DATA_SWELL_DIR"), Some(DataValue::Int(1)));
    h.mob(|cx| set_swell_dir(cx, -1));
    assert_eq!(slot(&mut h, "DATA_SWELL_DIR"), None);
}

/// An ignited creeper primes (the sound on the first swell), swells for its fuse, and at 30
/// explodes with radius 3 through `entity.explosion_prime`, then leaves the level.
#[test]
fn ignited_creeper_explodes_after_its_fuse() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    data(&mut h).ignited = true;
    for n in 1..30 {
        assert!(!h.mob(tick), "tick {n}");
        assert_eq!(data(&mut h).swell, n);
    }
    let primed = crate::entity::mob::sounds::sound_id("minecraft:entity.creeper.primed").unwrap();
    let sounds: Vec<(f32, f32)> = h
        .world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|e| match e {
            EntityEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } if *sound == primed => Some((*volume, *pitch)),
            _ => None,
        })
        .collect();
    assert_eq!(sounds, [(1.0, 0.5)]);
    assert_eq!(exploded(&h), None);
    assert!(h.mob(tick));
    assert_eq!(exploded(&h), Some(3.0));
    assert!(h.world.context_ref().entities.get(h.id).is_none());
    let calls = hooks.calls_of(HookId::ExplosionPrime);
    assert!(
        matches!(&calls[..], [Call::ExplosionPrime(_, event)] if event.radius == 3.0 && !event.fire),
        "{calls:?}"
    );
}

/// A powered creeper's radius doubles; the hook may change it.
#[test]
fn powered_and_modified_radius() {
    let mut h = harness();
    data(&mut h).powered = true;
    h.mob(super::explode);
    assert_eq!(exploded(&h), Some(6.0));

    let mut h = harness();
    let hooks = hooked(&mut h);
    hooks.answer(HookId::ExplosionPrime, Answer::Explosion(1.5, false));
    h.mob(super::explode);
    assert_eq!(exploded(&h), Some(1.5));
}

/// A cancelled prime keeps the creeper: the swell restarts and it is no longer ignited.
#[test]
fn cancelled_prime_resets_the_fuse() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    hooks.answer(HookId::ExplosionPrime, Answer::Cancel);
    data(&mut h).ignited = true;
    data(&mut h).swell = 29;
    assert!(!h.mob(tick));
    assert_eq!(exploded(&h), None);
    assert!(h.world.context_ref().entities.get(h.id).is_some());
    assert_eq!(data(&mut h).swell, 0);
    assert!(!data(&mut h).ignited);
    assert_eq!(slot(&mut h, "DATA_IS_IGNITED"), None);
}

/// Without a direction or ignition the swell shrinks to 0 and never explodes.
#[test]
fn idle_creeper_does_not_swell() {
    let mut h = harness();
    data(&mut h).swell = 3;
    for _ in 0..5 {
        assert!(!h.mob(tick));
    }
    assert_eq!(data(&mut h).swell, 0);
    assert_eq!(data(&mut h).old_swell, 0);
}

/// Flint and steel ignites (the use sound for everyone else, one `E` draw for its pitch,
/// `entity.creeper_ignite`); a cancelled event leaves the flag; other items pass.
#[test]
fn igniting_with_flint_and_steel() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    give(&mut h, "minecraft:flint_and_steel");
    let mut expected = h.world.context_ref().entity_random.clone();
    let pitch = expected.next_float() * 0.4 + 0.8;
    let result = h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert!(data(&mut h).ignited);
    assert_eq!(
        slot(&mut h, "DATA_IS_IGNITED"),
        Some(DataValue::Boolean(true))
    );
    assert!(same(&h.world.context_ref().entity_random, &expected));
    let use_sound =
        crate::entity::mob::sounds::sound_id("minecraft:item.flintandsteel.use").unwrap();
    assert!(h.world.context_ref().events.entities.events().iter().any(
        |e| matches!(e, EntityEvent::Sound { sound, pitch: p, except: Some(PLAYER), .. }
                if *sound == use_sound && *p == pitch)
    ));
    assert_eq!(hooks.calls_of(HookId::CreeperIgnite).len(), 1);
    // Already ignited: no second event.
    h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(hooks.calls_of(HookId::CreeperIgnite).len(), 1);

    let mut h = harness();
    let hooks = hooked(&mut h);
    hooks.answer(HookId::CreeperIgnite, Answer::Cancel);
    give(&mut h, "minecraft:fire_charge");
    let result = h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert!(!data(&mut h).ignited);

    give(&mut h, "minecraft:stick");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
}

/// A landing adds `⌊distance × 1.5⌋` to the swell, capped at the fuse less 5.
#[test]
fn falls_shorten_the_fuse() {
    let mut h = harness();
    h.mob(|cx| on_fall(cx, 4.0));
    assert_eq!(data(&mut h).swell, 6);
    h.mob(|cx| on_fall(cx, 30.0));
    assert_eq!(data(&mut h).swell, 25);
    assert_eq!(max_fall_distance(false, 20.0), 3);
    assert_eq!(max_fall_distance(true, 20.0), 22);
    assert_eq!(max_fall_distance(true, 0.5), 2);
}

/// A creeper's melee hit succeeds and deals nothing.
#[test]
fn melee_hit_is_harmless() {
    let mut h = harness();
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    let before = mob_of(&mut h, cow).living.health;
    let hit = h.mob(|cx| crate::entity::mob::attack::do_hurt_target(cx, EntityRef::Stored(cow)));
    assert!(hit);
    assert_eq!(mob_of(&mut h, cow).living.health, before);
}

/// A creeper with an effect leaves a lingering cloud of it, owned by the creeper.
#[test]
fn lingering_cloud_of_its_effects() {
    let mut h = harness();
    let speed = plank_data::effects::mob_effect_id("minecraft:speed").unwrap();
    let id = h.id;
    mob_of(&mut h, id)
        .living
        .effects
        .add(crate::living::effects::MobEffectInstance::new(
            u32::from(speed),
            200,
            1,
        ));
    let owner = h.world.context_ref().entities.get(h.id).unwrap().base.uuid;
    h.mob(super::explode);
    let clouds: Vec<_> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::AreaEffectCloud(cloud) => Some(cloud.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(clouds.len(), 1);
    let cloud = &clouds[0];
    assert_eq!(cloud.owner, Some(owner));
    assert_eq!(cloud.radius, 2.5);
    assert_eq!((cloud.duration, cloud.wait_time), (300, 10));
    assert_eq!(cloud.radius_on_use, -0.5);
    assert_eq!(cloud.potion_duration_scale, 0.25);
    assert_eq!(cloud.radius_per_tick, -2.5 / 300.0);
    let effects = crate::entity::projectile::potion::all_effects(&cloud.contents());
    assert_eq!(effects.len(), 1);
    assert_eq!(
        (effects[0].effect, effects[0].duration, effects[0].amplifier),
        (u32::from(speed), 200, 1)
    );
}

/// An exploding creeper runs `triggerOnDeathMobEffects(KILLED)` before its discard
/// (`Creeper.explodeCreeper`): a weaving creeper leaves cobwebs on the floor around it.
#[test]
fn exploding_creeper_runs_its_death_effects() {
    use plank_types::BlockPos;

    let mut h = harness();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            h.world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let weaving = plank_data::effects::mob_effect_id("minecraft:weaving").unwrap();
    let id = h.id;
    mob_of(&mut h, id)
        .living
        .effects
        .add(crate::living::effects::MobEffectInstance::new(
            u32::from(weaving),
            600,
            0,
        ));
    h.mob(super::explode);
    assert!(h.world.context_ref().entities.get(h.id).is_none());
    let cobweb = plank_data::blocks::default_state("minecraft:cobweb").unwrap();
    let webs = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| BlockPos::new(x, 64, z)))
        .filter(|&pos| h.world.state(pos) == cobweb)
        .count();
    assert!((2..=3).contains(&webs), "{webs} cobwebs");
}

/// Through the mob tick and the species dispatch: flint and steel ignites, and the creeper
/// explodes on its 30th tick, before its living tick.
#[test]
fn ignites_and_explodes_through_the_dispatch() {
    let mut h = harness();
    give(&mut h, "minecraft:flint_and_steel");
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    for _ in 0..29 {
        crate::entity::mob::tick::tick(&mut h.world, &mut crate::entity::players::NoPlayers, h.id);
    }
    assert!(h.world.context_ref().entities.get(h.id).is_some());
    crate::entity::mob::tick::tick(&mut h.world, &mut crate::entity::players::NoPlayers, h.id);
    assert!(h.world.context_ref().entities.get(h.id).is_none());
    assert_eq!(exploded(&h), Some(3.0));
}

/// A landing from a fall grows the swell (`causeFallDamage`'s creeper part): 26.3 takes the
/// landing from the move, 26.4 from the block effects pass.
#[test]
fn mv_b2_a_fall_swells_the_creeper() {
    use plank_types::BlockPos;

    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut h = Harness::new("minecraft:creeper", Vec3::new(0.5, 70.0, 0.5));
            h.world.put(
                BlockPos::new(0, 63, 0),
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
            );
            let mut swelled = 0;
            for _ in 0..40 {
                h.world.step(1);
                // The swell shrinks again while nothing ignites it: keep its peak.
                swelled = swelled.max(data(&mut h).swell);
            }
            assert!(swelled > 0, "{version:?}");
        });
    }
}
