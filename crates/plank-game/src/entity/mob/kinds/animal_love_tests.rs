//! The missing `Animal` kinds (the animal-class fix): an adult fed through the whole
//! `mobInteract` chain falls in love exactly as its official class does: the shared
//! `Animal` path for most, the horse family's `fedFood` (golden food only), the llama's
//! hay block and the camel's cactus, and no love at all for the zombie horse's shared
//! path, the happy ghast, the parrot and the egg-carrying turtle. `canFallInLove` is
//! asserted per kind, and the love reset on hurt (also gated on being an `Animal`) is
//! checked where the feeding expectation alone would not turn red before the fix.

use plank_items::ItemId;
use plank_types::Vec3;

use super::super::species::Species;
use super::*;
use crate::entity::EntityKind;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn item(name: &str) -> ItemId {
    ItemId::from_name(&format!("minecraft:{name}")).expect("item")
}

/// A world with one adult, full-health mob of `kind` at `AT` and a player holding `hand`.
fn world_with(kind: &str, hand: &str) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let mut facts = PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item(hand);
    world.add_player(facts);
    let id = world.add_mob(&format!("minecraft:{kind}"), AT);
    let mob = mob_mut(&mut world, id);
    mob.mob.ageable.as_mut().expect("ageable").age = 0;
    let max_health = mob.living.max_health();
    mob.living.health = max_health;
    (world, id)
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).expect("a mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn mob_of(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).expect("a mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// Tames a horse-family or llama mob in place.
fn tame(world: &mut MemoryWorld, id: i32) {
    match &mut mob_mut(world, id).species {
        Species::Horse(data) => data.tame.tame = true,
        Species::Donkey(data) => data.horse.tame.tame = true,
        Species::Mule(data) => data.horse.tame.tame = true,
        Species::SkeletonHorse(data) => data.horse.tame.tame = true,
        Species::ZombieHorse(data) => data.horse.tame.tame = true,
        Species::Llama(data) => data.horse.tame.tame = true,
        Species::TraderLlama(data) => data.llama.horse.tame.tame = true,
        other => panic!("not a horse kind: {other:?}"),
    }
}

fn edit_ageable(
    world: &mut MemoryWorld,
    id: i32,
    f: impl FnOnce(&mut crate::entity::mob::state::AgeableState),
) {
    f(mob_mut(world, id).mob.ageable.as_mut().expect("ageable"));
}

fn feed(world: &mut MemoryWorld, id: i32) -> InteractionResult {
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    interact(&mut cx, PLAYER, Hand::Main)
}

fn in_love(world: &MemoryWorld, id: i32) -> i32 {
    mob_of(world, id).mob.ageable.expect("ageable").in_love
}

fn can_fall(world: &MemoryWorld, id: i32) -> bool {
    can_fall_in_love(mob_of(world, id))
}

fn love_events(world: &MemoryWorld, id: i32) -> usize {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                crate::entity::events::EntityEvent::EntityEvent {
                    id: eid,
                    event: 18
                } if *eid == id
            )
        })
        .count()
}

fn sounds(world: &MemoryWorld) -> Vec<(u32, f32, f32)> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } => Some((*sound, *volume, *pitch)),
            _ => None,
        })
        .collect()
}

fn eat_sound(name: &str) -> u32 {
    crate::entity::mob::sounds::sound_id(name).expect("a registered sound")
}

/// Seeds `E`, interacts, and returns the result with the `E` fingerprint and the rest.
fn seeded_interact(world: &mut MemoryWorld, id: i32, seed: i64) -> InteractionResult {
    world.context().entity_random = JavaRandom::new(seed);
    feed(world, id)
}

fn next_e(world: &mut MemoryWorld) -> i32 {
    world.context().entity_random.next_int_unbounded()
}

fn expected_e(seed: i64, draws: impl FnOnce(&mut JavaRandom)) -> i32 {
    let mut random = JavaRandom::new(seed);
    draws(&mut random);
    random.next_int_unbounded()
}

/// A hurt that went through resets love (`Animal.actuallyHurt`).
fn hurt_resets_love(world: &mut MemoryWorld, id: i32) {
    edit_ageable(world, id, |ageable| ageable.in_love = 600);
    let mut players = world.memory_players().clone();
    let source = DamageSource::of("minecraft:generic");
    let outcome = HurtOutcome {
        hurt: true,
        ..HurtOutcome::default()
    };
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    on_hurt(&mut cx, &source, &outcome);
    assert_eq!(in_love(world, id), 0, "a hurt that went through ends love");
}

#[test]
fn horse_golden_food_sets_love_but_wheat_does_not() {
    let (mut world, id) = world_with("horse", "golden_carrot");
    tame(&mut world, id);
    assert!(can_fall(&world, id), "a horse can fall in love");
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1, "one love, no second path");
    assert_eq!(
        sounds(&world).len(),
        1,
        "one eat sound: {:?}",
        sounds(&world)
    );
    assert_eq!(sounds(&world)[0].0, eat_sound("minecraft:entity.horse.eat"));
    assert_eq!(
        next_e(&mut world),
        expected_e(42, |r| {
            r.next_float();
            r.next_float();
        }),
        "the eat pitch draws only"
    );

    let (mut world, id) = world_with("horse", "wheat");
    tame(&mut world, id);
    let result = feed(&mut world, id);
    assert!(!result.consumes_action(), "{result:?}");
    assert_eq!(
        in_love(&world, id),
        0,
        "wheat heals and tempers, it does not breed"
    );
}

#[test]
fn donkey_golden_food_sets_love_but_wheat_does_not() {
    let (mut world, id) = world_with("donkey", "golden_carrot");
    tame(&mut world, id);
    assert!(can_fall(&world, id));
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);
    assert_eq!(sounds(&world).len(), 1);
    assert_eq!(
        sounds(&world)[0].0,
        eat_sound("minecraft:entity.donkey.eat")
    );

    let (mut world, id) = world_with("donkey", "wheat");
    tame(&mut world, id);
    let result = feed(&mut world, id);
    assert!(!result.consumes_action(), "{result:?}");
    assert_eq!(in_love(&world, id), 0);
}

#[test]
fn mule_golden_food_sets_love_but_wheat_does_not() {
    let (mut world, id) = world_with("mule", "golden_apple");
    tame(&mut world, id);
    assert!(
        can_fall(&world, id),
        "a mule can fall in love (it still never mates)"
    );
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);
    assert_eq!(sounds(&world).len(), 1);
    assert_eq!(sounds(&world)[0].0, eat_sound("minecraft:entity.mule.eat"));

    let (mut world, id) = world_with("mule", "wheat");
    tame(&mut world, id);
    let result = feed(&mut world, id);
    assert!(!result.consumes_action(), "{result:?}");
    assert_eq!(in_love(&world, id), 0);
}

#[test]
fn skeleton_horse_on_foot_mounts_instead_of_eating() {
    // `SkeletonHorse.mobInteract` passes to `AbstractHorse`'s when tamed: no `fedFood`
    // branch, so golden food mounts the player and sets no love on foot.
    let (mut world, id) = world_with("skeleton_horse", "golden_carrot");
    tame(&mut world, id);
    assert!(can_fall(&world, id));
    let result = feed(&mut world, id);
    assert!(result.consumes_action(), "{result:?}");
    assert_eq!(in_love(&world, id), 0);
    assert_eq!(love_events(&world, id), 0);

    // Untamed, it passes outright: no consumption and no love.
    let (mut world, id) = world_with("skeleton_horse", "golden_carrot");
    let result = feed(&mut world, id);
    assert!(!result.consumes_action(), "{result:?}");
    assert_eq!(in_love(&world, id), 0);
}

#[test]
fn zombie_horse_golden_food_sets_love_through_fed_food_but_never_through_the_shared_path() {
    // `ZombieHorse.canFallInLove` is false, so the shared `Animal` path never sets love;
    // its own `fedFood` (`AbstractHorse.handleEating`) still does for golden food.
    let (mut world, id) = world_with("zombie_horse", "golden_carrot");
    tame(&mut world, id);
    assert!(
        !can_fall(&world, id),
        "the zombie horse itself never falls in love"
    );
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(sounds(&world).len(), 1);
    assert_eq!(
        sounds(&world)[0].0,
        eat_sound("minecraft:entity.zombie_horse.eat")
    );

    let (mut world, id) = world_with("zombie_horse", "wheat");
    tame(&mut world, id);
    let result = feed(&mut world, id);
    assert!(!result.consumes_action(), "{result:?}");
    assert_eq!(
        in_love(&world, id),
        0,
        "wheat must not reach the shared love path"
    );
}

#[test]
fn llama_hay_block_sets_love_but_wheat_does_not() {
    let (mut world, id) = world_with("llama", "hay_block");
    tame(&mut world, id);
    assert!(can_fall(&world, id));
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);
    assert_eq!(sounds(&world).len(), 1);
    assert_eq!(sounds(&world)[0].0, eat_sound("minecraft:entity.llama.eat"));
    assert_eq!(
        next_e(&mut world),
        expected_e(42, |r| {
            r.next_float();
            r.next_float();
        })
    );

    let (mut world, id) = world_with("llama", "wheat");
    tame(&mut world, id);
    let result = feed(&mut world, id);
    assert!(!result.consumes_action(), "{result:?}");
    assert_eq!(
        in_love(&world, id),
        0,
        "wheat tempers a llama, it does not breed it"
    );
}

#[test]
fn trader_llama_hay_block_sets_love_but_wheat_does_not() {
    let (mut world, id) = world_with("trader_llama", "hay_block");
    tame(&mut world, id);
    assert!(can_fall(&world, id));
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);
    assert_eq!(sounds(&world).len(), 1);
    assert_eq!(sounds(&world)[0].0, eat_sound("minecraft:entity.llama.eat"));

    let (mut world, id) = world_with("trader_llama", "wheat");
    tame(&mut world, id);
    let result = feed(&mut world, id);
    assert!(!result.consumes_action(), "{result:?}");
    assert_eq!(in_love(&world, id), 0);
}

#[test]
fn camel_cactus_sets_love_once_and_a_hurt_ends_it() {
    let (mut world, id) = world_with("camel", "cactus");
    assert!(can_fall(&world, id));
    // A damaged camel proves only the heal; the full-health adult is the love case.
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1, "one love, no second path");
    assert_eq!(
        sounds(&world).len(),
        1,
        "one eat sound: {:?}",
        sounds(&world)
    );
    assert_eq!(sounds(&world)[0].0, eat_sound("minecraft:entity.camel.eat"));
    assert_eq!(
        next_e(&mut world),
        expected_e(42, |r| {
            r.next_float();
            r.next_float();
        }),
        "the eat pitch draws only"
    );
    hurt_resets_love(&mut world, id);
}

#[test]
fn ocelot_trusting_fed_cod_falls_in_love() {
    let (mut world, id) = world_with("ocelot", "cod");
    match &mut mob_mut(&mut world, id).species {
        Species::Ocelot(data) => data.trusting = true,
        other => panic!("not an ocelot: {other:?}"),
    }
    assert!(can_fall(&world, id));
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);
    assert_eq!(
        next_e(&mut world),
        expected_e(42, |_| {}),
        "trusting passes to the shared path without draws"
    );
}

#[test]
fn rabbit_carrot_falls_in_love() {
    let (mut world, id) = world_with("rabbit", "carrot");
    assert!(can_fall(&world, id));
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);
    assert_eq!(next_e(&mut world), expected_e(42, |_| {}));
}

#[test]
fn turtle_seagrass_falls_in_love_unless_it_carries_an_egg() {
    let (mut world, id) = world_with("turtle", "seagrass");
    assert!(can_fall(&world, id));
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);

    let (mut world, id) = world_with("turtle", "seagrass");
    match &mut mob_mut(&mut world, id).species {
        Species::Turtle(data) => data.has_egg = true,
        other => panic!("not a turtle: {other:?}"),
    }
    assert!(!can_fall(&world, id), "an egg turtle cannot fall in love");
    let result = feed(&mut world, id);
    assert_eq!(result, InteractionResult::Pass);
    assert_eq!(in_love(&world, id), 0);
}

#[test]
fn parrot_seeds_never_set_love_and_a_hurt_ends_love() {
    // A seed whose taming roll misses (two pitch floats, then the roll).
    let seed = (0..1000)
        .find(|seed| {
            let mut r = JavaRandom::new(*seed);
            r.next_float();
            r.next_float();
            r.next_int(10) != 0
        })
        .expect("a missing-tame seed");
    let (mut world, id) = world_with("parrot", "wheat_seeds");
    assert!(
        can_fall(&world, id),
        "the parrot's own canFallInLove is the default"
    );
    let result = seeded_interact(&mut world, id, seed);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(
        in_love(&world, id),
        0,
        "`Parrot.isFood` is false: seeds only tame"
    );
    hurt_resets_love(&mut world, id);
}

#[test]
fn axolotl_tropical_fish_falls_in_love() {
    let (mut world, id) = world_with("axolotl", "tropical_fish_bucket");
    assert!(can_fall(&world, id));
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);
    assert_eq!(next_e(&mut world), expected_e(42, |_| {}));
}

#[test]
fn bee_poppy_falls_in_love_but_a_wither_rose_only_poisons() {
    let (mut world, id) = world_with("bee", "poppy");
    assert!(can_fall(&world, id));
    let result = seeded_interact(&mut world, id, 42);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(in_love(&world, id), 600);
    assert_eq!(love_events(&world, id), 1);

    let (mut world, id) = world_with("bee", "wither_rose");
    let result = feed(&mut world, id);
    assert!(result.consumes_action(), "{result:?}");
    assert_eq!(
        in_love(&world, id),
        0,
        "the flower's own effect branch runs instead"
    );
}

/// Wheat on a tamed, full-health adult horse or llama is not eaten (no heal, no
/// temper, no love); the official `fedFood` answer is `PASS`, returned directly
/// without the `Animal` super, so the whole chain answers `Pass` (the item's own
/// use goes on) and the shared path never breeds them. An untamed skeleton horse
/// likewise answers `PASS` outright, with no `AbstractHorse` super at all.
#[test]
fn uneaten_horse_family_food_passes_without_the_shared_path() {
    for kind in ["horse", "donkey", "llama"] {
        let (mut world, id) = world_with(kind, "wheat");
        tame(&mut world, id);
        let result = feed(&mut world, id);
        assert_eq!(result, InteractionResult::Pass, "{kind}");
        assert_eq!(in_love(&world, id), 0, "{kind} did not fall in love");
        assert_eq!(love_events(&world, id), 0, "{kind}");
    }

    let (mut world, id) = world_with("skeleton_horse", "golden_carrot");
    let result = feed(&mut world, id);
    assert_eq!(result, InteractionResult::Pass);
    assert_eq!(in_love(&world, id), 0);
}

/// A camel whose cactus is not eaten (full health and already in love) answers
/// `fedFood`'s `PASS` without the `Animal` super: the kind answers `PassNoSuper`
/// and the chain answers `Pass` without re-setting love. A baby camel holding
/// anything else fails outright (`FAIL`, no super); only a golden dandelion
/// reaches the super's age lock.
#[test]
fn camel_uneaten_cactus_and_baby_answers_stay_out_of_the_shared_path() {
    let (mut world, id) = world_with("camel", "cactus");
    edit_ageable(&mut world, id, |ageable| ageable.in_love = 600);
    let mut players = world.memory_players().clone();
    let result = {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        crate::entity::mob::kinds::camel::interact(&mut cx, PLAYER, Hand::Main)
    };
    assert_eq!(result, InteractionResult::PassNoSuper);
    let result = feed(&mut world, id);
    assert_eq!(result, InteractionResult::Pass);
    assert_eq!(
        in_love(&world, id),
        600,
        "the love was not set a second time"
    );
    assert_eq!(love_events(&world, id), 0);

    // A baby camel with a stick: `FAIL`, and no age-up or love from the shared path.
    let (mut world, id) = world_with("camel", "stick");
    edit_ageable(&mut world, id, |ageable| ageable.age = -1000);
    let result = feed(&mut world, id);
    assert_eq!(result, InteractionResult::Fail);
    assert_eq!(in_love(&world, id), 0);

    // A baby camel with a golden dandelion reaches the super: the age lock toggles.
    let (mut world, id) = world_with("camel", "golden_dandelion");
    edit_ageable(&mut world, id, |ageable| ageable.age = -1000);
    let result = feed(&mut world, id);
    assert!(result.consumes_action(), "{result:?}");
    let ageable = mob_of(&world, id).mob.ageable.expect("ageable");
    assert!(
        ageable.age_locked,
        "a baby camel takes the golden dandelion"
    );
    assert_eq!(ageable.age, -24000);
}

/// A second adult of `kind` beside the first, in love and ready to parent.
fn add_partner(world: &mut MemoryWorld, kind: &str, tamed: bool) -> i32 {
    let id = world.add_mob(&format!("minecraft:{kind}"), Vec3::new(10.5, 64.0, 8.5));
    let mob = mob_mut(world, id);
    mob.mob.ageable.as_mut().expect("ageable").age = 0;
    mob.mob.ageable.as_mut().expect("ageable").in_love = 600;
    let max_health = mob.living.max_health();
    mob.living.health = max_health;
    if tamed {
        tame(world, id);
    }
    id
}

/// Puts the first mob in love (the partner from [`add_partner`] already is).
fn set_in_love_pair(world: &mut MemoryWorld, id: i32) {
    edit_ageable(world, id, |ageable| ageable.in_love = 600);
}

fn can_mate_pair(world: &mut MemoryWorld, mother: i32, partner: i32) -> bool {
    let mut players = crate::entity::players::NoPlayers;
    let cx = MobCtx {
        world,
        players: &mut players,
        id: mother,
    };
    crate::entity::mob::breeding::can_mate(&cx, partner)
}

fn spawn_pair_child(world: &mut MemoryWorld, mother: i32, partner: i32) -> Option<i32> {
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id: mother,
    };
    crate::entity::mob::breeding::spawn_child(&mut cx, partner)
}

fn child_type(world: &MemoryWorld, child: i32) -> String {
    let entity = world.context_ref().entities.get(child).expect("child");
    crate::entity::types::type_name(entity.base.type_id)
        .expect("a type name")
        .to_owned()
}

fn assert_baby(world: &MemoryWorld, child: i32, kind: &str) {
    assert_eq!(child_type(world, child), format!("minecraft:{kind}"));
    let ageable = mob_of(world, child).mob.ageable.expect("ageable");
    assert_eq!(ageable.age, -24000, "the child is a baby");
}

#[test]
fn horse_pair_produces_a_horse_and_a_donkey_pair_a_mule() {
    let (mut world, mother) = world_with("horse", "stick");
    tame(&mut world, mother);
    set_in_love_pair(&mut world, mother);
    let father = add_partner(&mut world, "horse", true);
    assert!(can_mate_pair(&mut world, mother, father));
    let child = spawn_pair_child(&mut world, mother, father).expect("a foal");
    assert_baby(&world, child, "horse");

    let (mut world, mother) = world_with("horse", "stick");
    tame(&mut world, mother);
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "donkey", true);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a mule foal");
    assert_baby(&world, child, "mule");
}

#[test]
fn donkey_pair_produces_a_donkey() {
    let (mut world, mother) = world_with("donkey", "stick");
    tame(&mut world, mother);
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "donkey", true);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a donkey foal");
    assert_baby(&world, child, "donkey");
}

#[test]
fn mule_skeleton_horse_and_zombie_horse_pairs_never_mate() {
    for kind in ["mule", "skeleton_horse", "zombie_horse"] {
        let (mut world, mother) = world_with(kind, "stick");
        tame(&mut world, mother);
        set_in_love_pair(&mut world, mother);
        let partner = add_partner(&mut world, kind, true);
        assert!(
            !can_mate_pair(&mut world, mother, partner),
            "{kind} never mates, even in love"
        );
    }
}

#[test]
fn llama_pair_produces_a_llama_and_a_trader_pair_a_trader_llama() {
    let (mut world, mother) = world_with("llama", "stick");
    tame(&mut world, mother);
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "llama", true);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a llama calf");
    assert_baby(&world, child, "llama");

    // `TraderLlama.makeNewLlama` creates a trader llama (persistent): a trader
    // pair breeds a trader calf.
    let (mut world, mother) = world_with("trader_llama", "stick");
    tame(&mut world, mother);
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "trader_llama", true);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a llama calf");
    assert_baby(&world, child, "trader_llama");
}

#[test]
fn ocelot_pair_produces_an_ocelot() {
    let (mut world, mother) = world_with("ocelot", "stick");
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "ocelot", false);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a kitten");
    assert_baby(&world, child, "ocelot");
}

#[test]
fn camel_pair_produces_a_camel() {
    let (mut world, mother) = world_with("camel", "stick");
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "camel", false);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a calf");
    assert_baby(&world, child, "camel");
}

#[test]
fn rabbit_pair_produces_a_rabbit() {
    let (mut world, mother) = world_with("rabbit", "stick");
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "rabbit", false);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a kit");
    assert_baby(&world, child, "rabbit");
}

#[test]
fn turtle_pair_sets_the_egg_without_a_child() {
    let (mut world, mother) = world_with("turtle", "stick");
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "turtle", false);
    assert!(can_mate_pair(&mut world, mother, partner));
    assert_eq!(spawn_pair_child(&mut world, mother, partner), None);
    match &mob_of(&world, mother).species {
        Species::Turtle(data) => assert!(data.has_egg, "the mother carries the egg"),
        other => panic!("not a turtle: {other:?}"),
    }
    for parent in [mother, partner] {
        let ageable = mob_of(&world, parent).mob.ageable.expect("ageable");
        assert_eq!(
            (ageable.age, ageable.in_love),
            (6000, 0),
            "the parents are spent"
        );
    }
}

type BredRows = std::sync::Arc<std::sync::Mutex<Vec<(i32, Option<String>, String, String)>>>;

type StatRows = std::sync::Arc<std::sync::Mutex<Vec<(i32, &'static str, i32)>>>;

/// Records bred-animal awards and statistics; every other award method is ignored on
/// purpose, written out one by one.
#[derive(Debug, Default)]
struct RecordingBredAwards {
    bred: BredRows,
    stats: StatRows,
}

impl crate::award::AwardSink for RecordingBredAwards {
    fn award_stat(&mut self, player: i32, stat: &'static str, amount: i32) {
        self.stats.lock().unwrap().push((player, stat, amount));
    }

    fn award(&mut self, _player: i32, _kind: crate::stat::StatKind, _value: &str, _amount: i32) {}

    fn trigger(&mut self, _player: i32, _trigger: &'static str) {}

    fn placed_block(&mut self, _player: i32, _pos: plank_types::BlockPos, _state: u16) {}

    fn item_used_on_block(
        &mut self,
        _player: i32,
        _pos: plank_types::BlockPos,
        _state: u16,
        _item: &plank_items::ItemStack,
    ) {
    }

    fn consume_item(&mut self, _player: i32, _item: &plank_items::ItemStack) {}

    fn trigger_item(
        &mut self,
        _player: i32,
        _trigger: &'static str,
        _item: &plank_items::ItemStack,
    ) {
    }

    fn trigger_entity(&mut self, _player: i32, _trigger: &'static str, _entity_type: &str) {}

    fn trigger_loot(&mut self, _player: i32, _loot_table: &str) {}

    fn trigger_beacon(&mut self, _player: i32, _level: i32) {}

    fn bred_animals(&mut self, player: i32, child: Option<&str>, parent: &str, partner: &str) {
        self.bred.lock().unwrap().push((
            player,
            child.map(str::to_owned),
            parent.to_owned(),
            partner.to_owned(),
        ));
    }

    fn tamed_animal(&mut self, _player: i32, _animal: &crate::award::EntityFact) {}

    fn villager_trade(&mut self, _player: i32) {}

    fn trigger_facts(
        &mut self,
        _player: i32,
        _trigger: &'static str,
        _facts: crate::award::TriggerFacts,
    ) {
    }
}

#[test]
fn turtle_pair_awards_bred_animals_without_a_child() {
    let (mut world, mother) = world_with("turtle", "seagrass");
    let partner = world.add_mob("minecraft:turtle", Vec3::new(10.5, 64.0, 8.5));
    {
        let mob = mob_mut(&mut world, partner);
        mob.mob.ageable.as_mut().expect("ageable").age = 0;
        let max_health = mob.living.max_health();
        mob.living.health = max_health;
    }
    assert!(
        feed(&mut world, mother).consumes_action(),
        "the mother takes seagrass"
    );
    assert!(
        feed(&mut world, partner).consumes_action(),
        "the partner takes seagrass"
    );
    let awards = RecordingBredAwards::default();
    let bred = awards.bred.clone();
    let stats = awards.stats.clone();
    world.context().award = Box::new(awards);
    assert!(can_mate_pair(&mut world, mother, partner));
    assert_eq!(spawn_pair_child(&mut world, mother, partner), None);
    assert_eq!(
        *bred.lock().unwrap(),
        [(
            PLAYER,
            None,
            "minecraft:turtle".to_owned(),
            "minecraft:turtle".to_owned()
        )]
    );
    assert!(
        stats
            .lock()
            .unwrap()
            .iter()
            .any(|&(_, stat, amount)| stat == crate::stat::custom::ANIMALS_BRED && amount == 1),
        "the animals_bred statistic was awarded"
    );
}

/// Paper awards the statistic and fires `bred_animals` before adding the child:
/// a refused spawn (`entity.spawn` cancelled) still counts the breeding, and the
/// parents still age out of love.
#[test]
fn a_refused_child_spawn_still_awards_the_breeding() {
    let (mut world, mother) = world_with("cow", "wheat");
    assert!(
        feed(&mut world, mother).consumes_action(),
        "the mother is fed"
    );
    let partner = add_partner(&mut world, "cow", false);
    let awards = RecordingBredAwards::default();
    let bred = awards.bred.clone();
    let stats = awards.stats.clone();
    world.context().award = Box::new(awards);
    let hooks = std::sync::Arc::new(crate::hooks::recording::RecordingHooks::new());
    hooks.answer(
        crate::hooks::HookId::EntitySpawn,
        crate::hooks::recording::Answer::Cancel,
    );
    world.context().hooks = hooks;
    assert_eq!(spawn_pair_child(&mut world, mother, partner), None);
    assert_eq!(
        *bred.lock().unwrap(),
        [(
            PLAYER,
            Some("minecraft:cow".to_owned()),
            "minecraft:cow".to_owned(),
            "minecraft:cow".to_owned()
        )],
        "the trigger fired before the refused add"
    );
    assert!(
        stats
            .lock()
            .unwrap()
            .iter()
            .any(|&(_, stat, amount)| stat == crate::stat::custom::ANIMALS_BRED && amount == 1),
        "the animals_bred statistic was awarded"
    );
    for parent in [mother, partner] {
        let ageable = mob_of(&world, parent).mob.ageable.expect("ageable");
        assert_eq!(
            (ageable.age, ageable.in_love),
            (6000, 0),
            "the parents aged out of love"
        );
    }
}

#[test]
fn parrot_pair_never_mates() {
    let (mut world, mother) = world_with("parrot", "stick");
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "parrot", false);
    assert!(
        !can_mate_pair(&mut world, mother, partner),
        "`Parrot.canMate` is false"
    );
}

#[test]
fn axolotl_pair_produces_an_axolotl() {
    let (mut world, mother) = world_with("axolotl", "stick");
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "axolotl", false);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a larva");
    assert_baby(&world, child, "axolotl");
}

#[test]
fn bee_pair_produces_a_bee() {
    let (mut world, mother) = world_with("bee", "stick");
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "bee", false);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a bee");
    assert_baby(&world, child, "bee");
}

#[test]
fn happy_ghast_pair_in_love_produces_a_ghastling() {
    // Feeding never sets the love (point 1); the offspring code itself is the happy
    // ghast's own.
    let (mut world, mother) = world_with("happy_ghast", "stick");
    set_in_love_pair(&mut world, mother);
    let partner = add_partner(&mut world, "happy_ghast", false);
    assert!(can_mate_pair(&mut world, mother, partner));
    let child = spawn_pair_child(&mut world, mother, partner).expect("a ghastling");
    assert_baby(&world, child, "happy_ghast");
}

#[test]
fn happy_ghast_food_never_sets_love_but_a_hurt_ends_it_and_a_baby_takes_the_lock() {
    let (mut world, id) = world_with("happy_ghast", "ghast_tear");
    assert!(!can_fall(&world, id), "`HappyGhast.canFallInLove` is false");
    let result = feed(&mut world, id);
    assert_eq!(result, InteractionResult::Pass);
    assert_eq!(in_love(&world, id), 0);
    hurt_resets_love(&mut world, id);

    let (mut world, id) = world_with("happy_ghast", "golden_dandelion");
    edit_ageable(&mut world, id, |ageable| ageable.age = -1000);
    let result = feed(&mut world, id);
    assert!(result.consumes_action(), "{result:?}");
    let ageable = mob_of(&world, id).mob.ageable.expect("ageable");
    assert!(
        ageable.age_locked,
        "a baby ghastling takes the golden dandelion"
    );
    assert_eq!(ageable.age, -24000);
}
