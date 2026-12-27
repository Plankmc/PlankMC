//! CC's cow tests: the goal wiring, milking with its hook, the sound variants and the synched
//! variants.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::ItemId;
use plank_types::Vec3;

use super::super::super::species::Species;
use super::{interact, sounds, sync_variants};
use crate::entity::EntityKind;
use crate::entity::ai::Navigator;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn harness() -> Harness {
    Harness::new("minecraft:cow", Vec3::new(0.5, 64.0, 0.5))
}

fn give(h: &mut Harness, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name(item).unwrap();
    h.world.set_players(vec![facts]);
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

/// A8.3: the eight goals in insertion order, with the cow's speeds.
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
            (2, "BreedGoal"),
            (3, "TemptGoal"),
            (4, "FollowParentGoal"),
            (5, "WaterAvoidingRandomStrollGoal"),
            (6, "LookAtPlayerGoal"),
            (7, "RandomLookAroundGoal"),
        ]
    );
    assert!(ai.targets.goals.is_empty());
    assert!(ai.brain.is_none());
    assert!(ai.navigation.can_float(), "the float goal");
}

/// M3.4: an adult with a bucket is milked (the hook first, then the milk sound at the player
/// for everyone else); a calf, another item or a cancelled hook passes.
#[test]
fn milking() {
    let mut h = harness();
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    give(&mut h, "minecraft:bucket");
    let result = h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert_eq!(hooks.calls_of(HookId::BucketFill).len(), 1);
    let milk = crate::entity::mob::sounds::sound_id("minecraft:entity.cow.milk").unwrap();
    let events = h.world.context_ref().events.entities.events().to_vec();
    assert!(
        events.iter().any(|e| matches!(
            e,
            EntityEvent::Sound { sound, except: Some(PLAYER), volume, pitch, .. }
                if *sound == milk && *volume == 1.0 && *pitch == 1.0
        )),
        "{events:?}"
    );

    hooks.answer(HookId::BucketFill, Answer::Cancel);
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
    hooks.allow(HookId::BucketFill);

    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Off)),
        InteractionResult::Pass,
        "the off hand is empty"
    );
    give(&mut h, "minecraft:wheat");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
    give(&mut h, "minecraft:bucket");
    mob(&mut h).mob.ageable.as_mut().unwrap().age = -24000;
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
}

/// The sound set follows the sound variant.
#[test]
fn sound_variants() {
    let mut h = harness();
    let id = |name: &str| crate::entity::mob::sounds::sound_id(name);
    let classic = sounds(mob(&mut h), 0);
    assert_eq!(classic.ambient, id("minecraft:entity.cow.ambient"));
    assert_eq!(classic.step, id("minecraft:entity.cow.step"));
    if let Species::Cow(cow) = &mut mob(&mut h).species {
        cow.sound_variant = "minecraft:moody";
    }
    let moody = sounds(mob(&mut h), 0);
    assert_eq!(moody.ambient, id("minecraft:entity.cow_moody.ambient"));
    assert_eq!(moody.hurt, id("minecraft:entity.cow_moody.hurt"));
    assert_eq!(moody.death, id("minecraft:entity.cow_moody.death"));
}

/// Default variants stay unsynched; others are their registry ids.
#[test]
fn synched_variants() {
    let mut h = harness();
    let type_id = crate::entity::types::type_id("minecraft:cow").unwrap();
    let variant = index(type_id, "DATA_VARIANT_ID").unwrap();
    let sound = index(type_id, "DATA_SOUND_VARIANT_ID").unwrap();
    let mut species = mob(&mut h).species.clone();
    let mut data = crate::entity::data::SynchedData::default();
    sync_variants(type_id, &species, &mut data);
    assert_eq!(data.get(variant), None);
    assert_eq!(data.get(sound), None);
    if let Species::Cow(cow) = &mut species {
        cow.variant = "minecraft:warm";
        cow.sound_variant = "minecraft:moody";
    }
    sync_variants(type_id, &species, &mut data);
    assert_eq!(data.get(variant), Some(&DataValue::Encoded(vec![2])));
    assert_eq!(data.get(sound), Some(&DataValue::Encoded(vec![1])));
}

/// The dispatch reaches the breeding core: wheat makes an adult cow fall in love; the hurt
/// and death sounds are the species' own.
#[test]
fn feeding_and_species_sounds_through_the_dispatch() {
    let mut h = harness();
    give(&mut h, "minecraft:wheat");
    assert_eq!(
        h.mob(|cx| super::super::interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Server)
    );
    assert!(mob(&mut h).mob.ageable.unwrap().in_love > 0);
    let type_id = crate::entity::types::type_id("minecraft:cow").unwrap();
    let id = |name: &str| crate::entity::mob::sounds::sound_id(name);
    let m = mob(&mut h);
    assert_eq!(
        crate::entity::mob::living::species_sound(
            m,
            type_id,
            crate::entity::mob::spawn::SoundKind::Hurt
        ),
        id("minecraft:entity.cow.hurt")
    );
    assert_eq!(
        crate::entity::mob::living::species_sound(
            m,
            type_id,
            crate::entity::mob::spawn::SoundKind::Death
        ),
        id("minecraft:entity.cow.death")
    );
}

/// Paper's bucket event asks `mayInteract` at the cow's cell.
#[test]
fn a_cow_in_a_refused_cell_is_not_milked() {
    for bordered in [false, true] {
        let mut h = harness();
        let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
        facts.hands[0] = ItemId::from_name("minecraft:bucket").unwrap();
        if bordered {
            let mut border = crate::world::WorldBorder::new();
            let _ = border.set_center(100.0, 0.0);
            let _ = border.set_size(16.0);
            h.world.set_border(border);
        } else {
            facts.spawn_protection = Some(crate::interaction::rules::SpawnProtection {
                spawn: plank_types::BlockPos::new(0, 64, 0),
                radius: 16,
                any_ops: true,
                is_op: false,
                in_spawn_dimension: true,
            });
        }
        h.world.set_players(vec![facts]);
        assert_eq!(
            h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
            InteractionResult::Pass,
            "bordered: {bordered}"
        );
    }
}
