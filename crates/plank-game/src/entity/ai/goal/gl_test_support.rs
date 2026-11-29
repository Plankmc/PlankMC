//! Shared helpers of the goal library's tests (GL).

use plank_items::ItemId;
use plank_types::Vec3;

use crate::entity::ai::test_support::Harness;
use crate::entity::{EntityKind, EntityRef};
use crate::util::java_random::JavaRandom;
use crate::world::{BlockWorld, PlayerFacts};

/// A harness with a mob of `type_name` (no namespace) at the world position `pos`, in a
/// normal-difficulty overworld at night (sky darkening 11).
pub(crate) fn harness(type_name: &str, pos: Vec3) -> Harness {
    let mut h = Harness::new(&format!("minecraft:{type_name}"), pos);
    night(&mut h);
    h
}

/// Night: the sky darkening of day time 18000.
pub(crate) fn night(h: &mut Harness) {
    let context = h.world.context();
    context.environment.sky_darken = 11;
    context.environment.difficulty = 2;
}

/// Day: no sky darkening.
pub(crate) fn day(h: &mut Harness) {
    h.world.context().environment.sky_darken = 0;
}

/// Reseeds the entity random `E`.
pub(crate) fn seed_e(h: &mut Harness, seed: i64) {
    h.world.context().entity_random = JavaRandom::new(seed);
}

/// The next unbounded `nextInt` of `E` (the oracle's draw fingerprint).
pub(crate) fn next_e(h: &mut Harness) -> i32 {
    h.world.context().entity_random.next_int_unbounded()
}

/// The fingerprint after `draws` applied to a fresh random of `seed`.
pub(crate) fn expected(seed: i64, draws: impl FnOnce(&mut JavaRandom)) -> i32 {
    let mut random = JavaRandom::new(seed);
    draws(&mut random);
    random.next_int_unbounded()
}

/// Adds a mob of `type_name` at `pos`.
pub(crate) fn add_mob(h: &mut Harness, type_name: &str, pos: Vec3) -> i32 {
    h.world.add_mob(&format!("minecraft:{type_name}"), pos)
}

/// The record of the stored mob `id`, mutable.
pub(crate) fn mob_mut(h: &mut Harness, id: i32) -> &mut crate::entity::mob::Mob {
    match h.world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        Some(EntityKind::Mob(mob)) => mob,
        _ => panic!("{id} is not a mob"),
    }
}

/// The record of the stored mob `id`.
pub(crate) fn mob(h: &Harness, id: i32) -> &crate::entity::mob::Mob {
    match h.world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => mob,
        _ => panic!("{id} is not a mob"),
    }
}

/// Sets the harness mob's raw target.
pub(crate) fn set_target(h: &mut Harness, target: Option<EntityRef>) {
    let id = h.id;
    mob_mut(h, id).mob.target = target;
}

/// Adds a survival player `id` at `feet`, holding `main` in the main hand.
pub(crate) fn add_player(h: &mut Harness, id: i32, feet: Vec3, main: ItemId) {
    let mut facts = PlayerFacts::standing(id, feet);
    facts.hands[0] = main;
    h.world.add_player(facts);
}

/// The item id of `name` (no namespace).
pub(crate) fn item(name: &str) -> ItemId {
    ItemId::from_name(&format!("minecraft:{name}")).expect("item")
}

/// Moves the stored entity `id` to `pos`.
pub(crate) fn move_to(h: &mut Harness, id: i32, pos: Vec3) {
    let entities = &mut h.world.context().entities;
    if let Some(entity) = entities.get_mut(id) {
        entity.base.pos = pos;
        entity.base.old_pos = pos;
    }
    entities.moved(id);
}
