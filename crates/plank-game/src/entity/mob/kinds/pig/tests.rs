//! WPS's pig tests: the goal wiring, the codec, food, the sounds and the synched variants,
//! the eating sound and the piglet's box.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::super::super::species::{PigData, Species};
use super::{is_food, sounds, sync_variants};
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::nbt::{Decoded, decode_with, encode};
use crate::entity::players::PlayerPort;
use crate::entity::{EntityKind, ai::goal::GoalKind};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn harness() -> Harness {
    Harness::new("minecraft:pig", Vec3::new(0.5, 64.0, 0.5))
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn pig(h: &mut Harness) -> &mut PigData {
    match &mut mob(h).species {
        Species::Pig(pig) => pig,
        _ => unreachable!(),
    }
}

/// The nine goals in insertion order; the first tempt goal is the carrot on a stick's.
#[test]
fn goals_in_insertion_order() {
    let mut h = harness();
    let ai = mob(&mut h).ai.as_deref().unwrap();
    let goals: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|g| (g.priority, g.goal.java_name()))
        .collect();
    assert_eq!(
        goals,
        [
            (0, "FloatGoal"),
            (1, "PanicGoal"),
            (3, "BreedGoal"),
            (4, "TemptGoal"),
            (4, "TemptGoal"),
            (5, "FollowParentGoal"),
            (6, "WaterAvoidingRandomStrollGoal"),
            (7, "LookAtPlayerGoal"),
            (8, "RandomLookAroundGoal"),
        ]
    );
    let stick = ItemId::from_name("minecraft:carrot_on_a_stick").unwrap();
    assert!(matches!(&ai.goals.goals[3].goal, GoalKind::Tempt(t) if t.item == Some(stick)));
    assert!(matches!(&ai.goals.goals[4].goal, GoalKind::Tempt(t) if t.item.is_none()));
    assert!(ai.targets.goals.is_empty());
}

/// `variant` and `sound_variant` round-trip; an unknown name keeps the current variant.
#[test]
fn codec_round_trip() {
    let mut h = harness();
    *pig(&mut h) = PigData {
        variant: "minecraft:warm",
        sound_variant: "minecraft:big",
        ..PigData::default()
    };
    let entity = h.world.context_ref().entities.get(h.id).unwrap().clone();
    let mut stored = encode(&entity).unwrap();
    assert_eq!(stored.string("variant"), Some("minecraft:warm"));
    assert_eq!(stored.string("sound_variant"), Some("minecraft:big"));
    let Decoded::Record(loaded) = decode_with(&stored, &mut JavaRandom::new(0)) else {
        panic!("a pig decodes into a record");
    };
    assert!(
        matches!(&loaded.kind, EntityKind::Mob(m) if m.species == Species::Pig(PigData {
            variant: "minecraft:warm",
            sound_variant: "minecraft:big",
            ..PigData::default()
        }))
    );
    stored.insert("variant", Tag::String("minecraft:spotted".to_owned()));
    stored.insert("sound_variant", Tag::String("mini".to_owned()));
    let Decoded::Record(loaded) = decode_with(&stored, &mut JavaRandom::new(0)) else {
        panic!("decodes");
    };
    assert!(
        matches!(&loaded.kind, EntityKind::Mob(m) if m.species == Species::Pig(PigData {
            variant: "minecraft:temperate",
            sound_variant: "minecraft:mini",
            ..PigData::default()
        }))
    );
    let bare = Compound::new().with("id", "minecraft:pig").with(
        "Pos",
        Tag::List(vec![Tag::Double(0.0), Tag::Double(64.0), Tag::Double(0.0)]),
    );
    assert!(matches!(
        decode_with(&bare, &mut JavaRandom::new(0)),
        Decoded::Record(_)
    ));
}

/// `#pig_food`: carrots, potatoes and beetroots; not wheat.
#[test]
fn food() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let item = |name: &str| ItemId::from_name(name).unwrap();
    assert!(is_food(item("minecraft:carrot")));
    assert!(is_food(item("minecraft:potato")));
    assert!(is_food(item("minecraft:beetroot")));
    assert!(!is_food(item("minecraft:wheat")));
    assert!(!is_food(item("minecraft:carrot_on_a_stick")));
}

/// The sound set follows the sound variant; a piglet has its own; the step is the pig's.
#[test]
fn sound_variants() {
    let mut h = harness();
    let id = |name: &str| crate::entity::mob::sounds::sound_id(name);
    let classic = sounds(mob(&mut h), 0);
    assert_eq!(classic.ambient, id("minecraft:entity.pig.ambient"));
    assert_eq!(classic.step, id("minecraft:entity.pig.step"));
    pig(&mut h).sound_variant = "minecraft:big";
    let big = sounds(mob(&mut h), 0);
    assert_eq!(big.ambient, id("minecraft:entity.pig_big.ambient"));
    assert_eq!(big.death, id("minecraft:entity.pig_big.death"));
    assert_eq!(big.step, id("minecraft:entity.pig.step"));
    mob(&mut h).mob.ageable.as_mut().unwrap().age = -24000;
    let baby = sounds(mob(&mut h), 0);
    assert_eq!(baby.hurt, id("minecraft:entity.baby_pig.hurt"));
    assert_eq!(baby.step, id("minecraft:entity.baby_pig.step"));
}

/// Default variants stay unsynched; others are their registry ids (`big`, `classic`,
/// `mini`).
#[test]
fn synched_variants() {
    let type_id = crate::entity::types::type_id("minecraft:pig").unwrap();
    let variant = index(type_id, "DATA_VARIANT_ID").unwrap();
    let sound = index(type_id, "DATA_SOUND_VARIANT_ID").unwrap();
    let mut data = crate::entity::data::SynchedData::default();
    sync_variants(type_id, &PigData::default(), &mut data);
    assert_eq!(data.get(variant), None);
    assert_eq!(data.get(sound), None);
    let other = PigData {
        variant: "minecraft:cold",
        sound_variant: "minecraft:mini",
        ..PigData::default()
    };
    sync_variants(type_id, &other, &mut data);
    assert_eq!(data.get(variant), Some(&DataValue::Encoded(vec![0])));
    assert_eq!(data.get(sound), Some(&DataValue::Encoded(vec![2])));
}

/// Feeding an adult falls in love and plays the variant's eat sound with the voice pitch.
#[test]
fn feeding_plays_the_eat_sound() {
    let mut h = harness();
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name("minecraft:carrot").unwrap();
    h.world.set_players(vec![facts]);
    pig(&mut h).sound_variant = "minecraft:mini";
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    let eat = crate::entity::mob::sounds::sound_id("minecraft:entity.pig_mini.eat").unwrap();
    let events = h.world.context_ref().events.entities.events().to_vec();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EntityEvent::Sound { sound, .. } if *sound == eat)),
        "{events:?}"
    );
}

/// A piglet's box and eyes.
#[test]
fn piglet_dimensions() {
    let type_id = crate::entity::types::type_id("minecraft:pig").unwrap();
    let species = Species::Pig(PigData::default());
    assert_eq!(
        crate::entity::mob::dimensions(type_id, &species, true),
        (0.45, 0.45, 0.406_25)
    );
}

/// M11d RD: a held saddle equips into the saddle slot of an adult pig.
#[test]
fn m11d_rd_saddle_equips_by_use() {
    let mut h = harness();
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name("minecraft:saddle").unwrap();
    h.world.set_players(vec![facts]);
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert!(crate::entity::mob::saddle::is_saddled(mob(&mut h)));
    let saddle = ItemId::from_name("minecraft:saddle").unwrap();
    assert_eq!(
        mob(&mut h).mob.equipment.get(EquipmentSlot::Saddle).item(),
        saddle
    );
}

/// M11d RD: a saddled pig mounts its player; the saddle alone is not a controller: the
/// carrot on a stick is.
#[test]
fn m11d_rd_saddled_pig_mounts_its_player() {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5)));
    let pig = world.add_mob("minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
    if let EntityKind::Mob(record) = &mut world.context().entities.get_mut(pig).unwrap().kind {
        record.mob.equipment.set(
            EquipmentSlot::Saddle,
            ItemStack::of(ItemId::from_name("minecraft:saddle").unwrap(), 1),
        );
    }
    let mut players = world.memory_players().clone();
    {
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut world,
            players: &mut players,
            id: pig,
        };
        assert_eq!(
            crate::entity::mob::kinds::interact(&mut cx, PLAYER, Hand::Main),
            InteractionResult::Success(SwingSource::Server)
        );
    }
    *world.memory_players_mut() = players;
    assert_eq!(world.memory_players().vehicle(PLAYER), Some(pig));
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(pig)
            .unwrap()
            .base
            .passenger_ids,
        vec![PLAYER]
    );
    // Without the stick in hand, the player is no controller; with it, it is.
    let ride_input = crate::entity::riding::RideInput::default();
    world
        .memory_players_mut()
        .set_ride_input(PLAYER, ride_input);
    assert_eq!(
        crate::entity::riding::controlling_player(&world, world.memory_players(), pig),
        None
    );
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name("minecraft:carrot_on_a_stick").unwrap();
    world.set_players(vec![facts]);
    assert_eq!(
        crate::entity::riding::controlling_player(&world, world.memory_players(), pig),
        Some(PLAYER)
    );
}
