//! HA's focused tests (`m11d_ha`): the horse codec, variant packing, stat draws, temper and
//! taming, saddle and armour, offspring genetics and the `mobdata_d` horse lines.

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::mob::kinds::abstract_horse::{self, HorseData};
use crate::entity::mob::tame::{TameData, TameKeys};
use crate::entity::players::PlayerPort;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn horse_type() -> i32 {
    crate::entity::types::type_id("minecraft:horse").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn horse_of(world: &dyn BlockWorld, id: i32) -> HorseData {
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    match &mob.species {
        Species::Horse(data) => data.clone(),
        _ => panic!("not a horse"),
    }
}

fn edit_horse(world: &mut dyn BlockWorld, id: i32, f: impl FnOnce(&mut HorseData)) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let Species::Horse(data) = &mut mob.species else {
        panic!("not a horse")
    };
    f(data);
}

fn entity_events(world: &dyn BlockWorld) -> Vec<i8> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect()
}

#[test]
fn m11d_ha_codec_round_trips_the_defaults() {
    let data = HorseData::default();
    let mut out = Compound::new();
    data.save_horse(&mut out);
    assert_eq!(out.get("EatingHaystack"), Some(&Tag::Byte(0)));
    assert_eq!(out.get("Bred"), Some(&Tag::Byte(0)));
    assert_eq!(out.get("Temper"), Some(&Tag::Int(0)));
    assert_eq!(out.get("Tame"), Some(&Tag::Byte(0)));
    assert_eq!(out.get("Owner"), None);
    assert_eq!(out.get("Variant"), None, "no variant is stored yet");
    let mut back = HorseData::default();
    back.load_horse(&out);
    assert_eq!(back, data);
}

#[test]
fn m11d_ha_codec_reads_the_horse_keys() {
    let owner = Tag::IntArray(vec![1, 2, 3, 4]);
    let nbt = Compound::new()
        .with("EatingHaystack", true)
        .with("Bred", true)
        .with("Temper", 42)
        .with("Tame", true)
        .with("Owner", owner.clone())
        .with("Variant", 773);
    let mut data = HorseData::default();
    data.load_horse(&nbt);
    assert!(data.eating && data.bred);
    assert_eq!(data.temper, 42);
    assert!(data.is_tamed());
    assert_eq!(
        data.tame.owner,
        Some((1_u128 << 96) | (2 << 64) | (3 << 32) | 4)
    );
    assert_eq!(data.variant, Some(773));
    let mut out = Compound::new();
    data.save_horse(&mut out);
    assert_eq!(out.get("Owner"), Some(&owner));
    assert_eq!(out.get("Variant"), Some(&Tag::Int(773)));
}

#[test]
fn m11d_ha_codec_keeps_a_legacy_owner_verbatim() {
    // The 26.3 owner codec is a UUID; an old world's player name is kept as it was.
    let nbt = Compound::new()
        .with("Tame", true)
        .with("Owner", Tag::String("Notch".to_owned()));
    let mut data = HorseData::default();
    data.load(&nbt);
    assert!(data.is_tamed());
    assert_eq!(data.tame.owner, None);
    assert_eq!(
        data.tame.raw_owner(),
        Some(&Tag::String("Notch".to_owned()))
    );
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Owner"), Some(&Tag::String("Notch".to_owned())));
}

#[test]
fn m11d_ha_variant_packs_colour_and_markings() {
    assert_eq!(packed_variant(5, 3), 773);
    assert_eq!(packed_variant(0, 0), 0);
    assert_eq!(packed_variant(6, 4), 1030);
    assert_eq!(variant_colour(773), 5);
    assert_eq!(variant_markings(773), 3);
    assert_eq!(variant_colour(1030), 6);
    assert_eq!(variant_markings(1030), 4);
}

/// The stat draws of a fresh `LegacyRandom(0)`: health from `nextInt(8) = 5` and
/// `nextInt(9) = 7`, speed and jump from the next six doubles, saved in Paper's hash order.
#[test]
fn m11d_ha_attribute_draws_match_the_oracle_seed_0() {
    let mut state = crate::living::LivingState::new_mob(horse_type());
    let mut random = LegacyRandom::new(0);
    abstract_horse::randomize_attributes(&mut state.attributes, &mut random);
    assert_eq!(state.attributes.base("minecraft:max_health"), 27.0);
    assert_eq!(
        state.attributes.base("minecraft:movement_speed"),
        0.219_629_310_480_209_87
    );
    assert_eq!(
        state.attributes.base("minecraft:jump_strength"),
        0.663_190_578_363_378_5
    );
    let mut out = Compound::new();
    state.attributes.write_nbt(&mut out);
    let ids: Vec<String> = out
        .list("attributes")
        .unwrap()
        .iter()
        .filter_map(|entry| match entry {
            Tag::Compound(entry) => entry.string("id").map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids,
        [
            "minecraft:follow_range",
            "minecraft:movement_speed",
            "minecraft:jump_strength",
            "minecraft:max_health"
        ],
        "the saved order is Paper's"
    );
}

#[test]
fn m11d_ha_food_values_and_temper() {
    assert_eq!(
        abstract_horse::food_values(item("minecraft:wheat")),
        Some((2.0, 20, 3))
    );
    assert_eq!(
        abstract_horse::food_values(item("minecraft:hay_block")),
        Some((20.0, 180, 0))
    );
    assert_eq!(
        abstract_horse::food_values(item("minecraft:golden_carrot")),
        Some((4.0, 60, 5))
    );
    assert_eq!(abstract_horse::food_values(item("minecraft:stone")), None);
    let mut data = HorseData::default();
    assert_eq!(data.modify_temper(98), 98);
    assert_eq!(data.modify_temper(5), 100, "clamped to the maximum");
    assert_eq!(data.modify_temper(-200), 0, "clamped to zero");
}

#[test]
fn m11d_ha_food_tag_is_the_horse_food_tag() {
    plank_mojang::testing::install_registries().expect("official server jar");
    assert!(abstract_horse::is_food(item("minecraft:wheat")));
    assert!(abstract_horse::is_food(item("minecraft:golden_apple")));
    assert!(!abstract_horse::is_food(item("minecraft:stone")));
    assert!(kinds_is_food(item("minecraft:apple")));
}

fn kinds_is_food(food: ItemId) -> bool {
    crate::entity::mob::kinds::is_food(horse_type(), food)
}

#[test]
fn m11d_ha_offspring_attribute_mixes_the_parents() {
    // A hand-computed value: both parents clamped into 15..=30, the average plus the spread
    // times a three-draw quality from `LegacyRandom(42)`.
    let mut random = LegacyRandom::new(42);
    let value =
        abstract_horse::create_offspring_attribute(28.0, 22.0, 15.0, 30.0, || random.next_double());
    assert_eq!(value, 25.768_273_124_938_805);
    let mut random = LegacyRandom::new(42);
    let jump = abstract_horse::create_offspring_attribute(
        0.745_588_217_450_887_3,
        0.705_403_961_982_148_7,
        abstract_horse::MIN_JUMP_STRENGTH,
        abstract_horse::MAX_JUMP_STRENGTH,
        || random.next_double(),
    );
    assert_eq!(jump, 0.741_606_722_539_138_3);
}

#[test]
fn m11d_ha_offspring_mirrors_an_overshoot() {
    // Both parents at the maximum: the average is the maximum and any positive quality
    // mirrors back below it.
    let mut random = LegacyRandom::new(7);
    let value =
        abstract_horse::create_offspring_attribute(30.0, 30.0, 15.0, 30.0, || random.next_double());
    #[allow(
        clippy::manual_range_contains,
        reason = "the mirrored range is half-open"
    )]
    {
        assert!(value < 30.0 && value >= 15.0, "{value}");
    }
    let mut random = LegacyRandom::new(7);
    let low =
        abstract_horse::create_offspring_attribute(15.0, 15.0, 15.0, 30.0, || random.next_double());
    assert!(low > 15.0 && low <= 30.0, "{low}");
}

#[test]
fn m11d_ha_synched_flags_follow_the_data() {
    let type_id = horse_type();
    let mut data = SynchedData::default();
    let mut horse = HorseData::default();
    sync_data(type_id, &horse, &mut data);
    assert_eq!(data.get(index(type_id, "DATA_ID_FLAGS").unwrap()), None);
    horse.tame.tame = true;
    horse.eating = true;
    sync_data(type_id, &horse, &mut data);
    let flags = data.get(index(type_id, "DATA_ID_FLAGS").unwrap());
    assert_eq!(flags, Some(&DataValue::Byte(FLAG_TAME | FLAG_EATING)));
    horse.variant = Some(773);
    sync_data(type_id, &horse, &mut data);
    assert_eq!(
        data.get(index(type_id, "DATA_ID_TYPE_VARIANT").unwrap()),
        Some(&DataValue::Int(773))
    );
}

#[test]
fn m11d_ha_interact_equips_a_saddle_on_a_tamed_horse() {
    use crate::interaction::place_context::Hand;
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:saddle");
    world.add_player(facts);
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |data| data.tame.tame = true);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let result = kinds_interact(&mut cx, Hand::Main);
    assert!(result.consumes_action(), "{result:?}");
    let entity = cx.world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    assert!(!mob.mob.equipment.get(EquipmentSlot::Saddle).is_empty());
}

fn kinds_interact(cx: &mut MobCtx<'_>, hand: Hand) -> InteractionResult {
    crate::entity::mob::kinds::interact(cx, PLAYER, hand)
}

#[test]
fn m11d_ha_goal_list_is_vanilla_order() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    let list: Vec<(i32, &str)> = mob
        .ai
        .as_ref()
        .unwrap()
        .goals
        .goals
        .iter()
        .map(|wrapped| (wrapped.priority, wrapped.goal.java_name()))
        .collect();
    assert_eq!(
        list,
        [
            (1, "RunAroundLikeCrazyGoal"),
            (2, "BreedGoal"),
            (4, "FollowParentGoal"),
            (6, "WaterAvoidingRandomStrollGoal"),
            (7, "LookAtPlayerGoal"),
            (8, "RandomLookAroundGoal"),
            (9, "RandomStandGoal"),
            (0, "FloatGoal"),
            (1, "MountPanicGoal"),
            (3, "TemptGoal"),
        ],
        "the AbstractHorse goals then addBehaviourGoals, in call order"
    );
}

/// Runs `f` with an [`AiCx`] over the horse `id` and the AI parts of `ai`.
fn with_horse_ai<R>(
    world: &mut MemoryWorld,
    players: &mut crate::world::memory::MemoryPlayers,
    id: i32,
    ai: &mut crate::entity::ai::MobAi,
    f: impl FnOnce(&mut crate::entity::ai::AiCx<'_, '_>) -> R,
) -> R {
    let mut mob = MobCtx { world, players, id };
    let mut parts = crate::entity::ai::AiParts {
        navigation: &mut ai.navigation,
        moves: &mut ai.moves,
        look: &mut ai.look,
        jump: &mut ai.jump,
        body: &mut ai.body,
        sensing: &mut ai.sensing,
    };
    let mut cx = parts.cx(&mut mob);
    f(&mut cx)
}

/// Mounts the player [`PLAYER`] on the horse `id`.
fn mount(world: &mut MemoryWorld, id: i32) {
    let mut players = world.memory_players().clone();
    assert!(crate::entity::mount::mount_player(
        world,
        &mut players,
        PLAYER,
        id
    ));
    *world.memory_players_mut() = players;
}

/// The first seed whose next `nextInt(bound)` is `wanted`.
fn seed_for(bound: i32, wanted: i32) -> i64 {
    (0..10_000)
        .find(|seed| crate::util::java_random::JavaRandom::new(*seed).next_int(bound) == wanted)
        .unwrap()
}

/// A foal whose player holds a golden dandelion in either hand passes to the
/// `Animal` super (`player.isHolding` checks both hands), even with food in the
/// used hand: no `fedFood`.
#[test]
fn m11d_ha_a_foal_with_a_golden_dandelion_in_either_hand_passes() {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:wheat");
    facts.hands[1] = item("minecraft:golden_dandelion");
    world.add_player(facts);
    let id = world.add_mob("minecraft:horse", AT);
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob")
        };
        if let Some(ageable) = &mut mob.mob.ageable {
            ageable.age = -2400;
        }
    }
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        interact(&mut cx, PLAYER, Hand::Main),
        InteractionResult::Pass,
        "the golden dandelion in the off hand sends the foal to the super"
    );
}

/// A horse carrying a rider passes to the `Animal` super (`isVehicle` is having
/// passengers, not riding something): wheat does not run `fedFood` (no temper),
/// it falls in love through the breeding core instead.
#[test]
fn m11d_ha_a_ridden_horse_passes_food_to_the_animal_super() {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:wheat");
    world.add_player(facts);
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |data| data.temper = 0);
    mount(&mut world, id);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let result = kinds_interact(&mut cx, Hand::Main);
    assert!(result.consumes_action(), "the super answers: {result:?}");
    assert_eq!(horse_of(&*cx.world, id).temper, 0, "fedFood did not run");
    let crate::entity::EntityKind::Mob(mob) =
        &cx.world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!("not a mob")
    };
    assert_eq!(
        mob.mob.ageable.map_or(-1, |ageable| ageable.in_love),
        600,
        "the breeding core put the horse in love"
    );
}

#[test]
fn m11d_ha_failed_taming_roll_raises_the_temper_and_throws_the_rider() {
    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |data| data.temper = 0);
    mount(&mut world, id);
    // The goal's tick gate is `nextInt(adjustedTickDelay(50))` = `nextInt(25)`.
    world.context().entity_random = crate::util::java_random::JavaRandom::new(seed_for(25, 0));
    let mut players = world.memory_players().clone();
    let mut ai = crate::entity::ai::MobAi::default();
    let mut goal = goals::RunAroundLikeCrazyGoal::new(1.2);
    with_horse_ai(&mut world, &mut players, id, &mut ai, |cx| goal.tick(cx));
    assert_eq!(players.vehicle(PLAYER), None, "the rider is thrown");
    assert_eq!(horse_of(&world, id).temper, 5);
    assert!(entity_events(&world).contains(&6), "the angry event");
}

#[test]
fn m11d_ha_successful_taming_roll_tames_the_horse() {
    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |data| {
        data.temper = abstract_horse::MAX_TEMPER;
    });
    mount(&mut world, id);
    world.context().entity_random = crate::util::java_random::JavaRandom::new(seed_for(25, 0));
    let mut players = world.memory_players().clone();
    let mut ai = crate::entity::ai::MobAi::default();
    let mut goal = goals::RunAroundLikeCrazyGoal::new(1.2);
    with_horse_ai(&mut world, &mut players, id, &mut ai, |cx| goal.tick(cx));
    let data = horse_of(&world, id);
    assert!(data.is_tamed());
    assert_eq!(data.tame.owner, Some(u128::from(PLAYER.cast_unsigned())));
    assert!(entity_events(&world).contains(&7), "the heart event");
}

#[test]
fn m11d_ha_random_stand_goal_draws_and_rears() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    let mut ai = crate::entity::ai::MobAi::default();
    let mut goal = goals::RandomStandGoal::new();
    assert_eq!(goal.next_stand, -goals::AMBIENT_STAND_INTERVAL);
    // After the increment the counter is 1000: every `nextInt(1000)` is below it, so only the
    // second roll (`nextInt(10) == 0`) decides.
    goal.next_stand = 999;
    let seed = (0..10_000)
        .find(|seed| {
            let mut random = crate::util::java_random::JavaRandom::new(*seed);
            random.next_int(1000);
            random.next_int(10) == 0
        })
        .unwrap();
    world.context().entity_random = crate::util::java_random::JavaRandom::new(seed);
    let mut players = world.memory_players().clone();
    assert!(with_horse_ai(&mut world, &mut players, id, &mut ai, |cx| {
        goal.can_use(cx)
    }));
    assert_eq!(goal.next_stand, -goals::AMBIENT_STAND_INTERVAL);
    with_horse_ai(&mut world, &mut players, id, &mut ai, |cx| goal.start(cx));
    assert_eq!(horse_of(&world, id).stand_counter, 20);
    assert!(horse_of(&world, id).is_standing());
}

#[test]
fn m11d_ha_jump_bar_start_rears() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |data| data.tame.tame = true);
    let saddle = item("minecraft:saddle");
    let entity = world.context().entities.get_mut(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        panic!()
    };
    mob.mob
        .equipment
        .set(EquipmentSlot::Saddle, plank_items::ItemStack::of(saddle, 1));
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert!(can_jump(cx.mob()));
    handle_start_jump(&mut cx);
    assert!(horse_of(cx.world, id).is_standing());
}

/// `playJumpSound` per kind (all at volume 0.4 and pitch 1.0): the horse's own for the
/// horse and the zombie horse, the donkey's and the mule's own, and the skeleton
/// horse's water sound only in water (its land sound is the horse's).
#[test]
fn m11d_ha_ridden_jump_sound_follows_the_kind() {
    use crate::entity::events::EntityEvent;
    let cases = [
        ("minecraft:horse", false, "minecraft:entity.horse.jump"),
        ("minecraft:donkey", false, "minecraft:entity.donkey.jump"),
        ("minecraft:mule", false, "minecraft:entity.mule.jump"),
        (
            "minecraft:skeleton_horse",
            false,
            "minecraft:entity.horse.jump",
        ),
        (
            "minecraft:skeleton_horse",
            true,
            "minecraft:entity.skeleton_horse.jump_water",
        ),
        (
            "minecraft:zombie_horse",
            false,
            "minecraft:entity.horse.jump",
        ),
        (
            "minecraft:zombie_horse",
            true,
            "minecraft:entity.horse.jump",
        ),
    ];
    for (kind, in_water, expected) in cases {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(kind, AT);
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .physics
            .in_water = in_water;
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        crate::entity::mob::kinds::handle_start_jump(&mut cx);
        let played: Vec<(u32, f32, f32)> = cx
            .world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter_map(|event| match event {
                EntityEvent::Sound {
                    sound,
                    volume,
                    pitch,
                    ..
                } => Some((*sound, *volume, *pitch)),
                _ => None,
            })
            .collect();
        let expected_id = crate::entity::mob::sounds::sound_id(expected)
            .unwrap_or_else(|| panic!("{expected} is a registered sound event"));
        assert_eq!(
            played,
            [(expected_id, 0.4, 1.0)],
            "{kind} in_water={in_water}"
        );
    }
}

/// One `eating()` case: the played sounds and the entity-random state afterwards.
fn eating_case(kind: &str, baby: bool, expected: Option<&str>) {
    use crate::entity::events::EntityEvent;
    use crate::util::java_random::JavaRandom;

    let mut world = MemoryWorld::new();
    let id = world.add_mob(kind, AT);
    if baby {
        let entity = world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob")
        };
        mob.mob.ageable.as_mut().unwrap().age = -24000;
    }
    world.context().entity_random = JavaRandom::new(42);
    let mut reference = JavaRandom::new(42);
    let expected_pitch =
        expected.map(|_| 1.0 + (reference.next_float() - reference.next_float()) * 0.2);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    eating(&mut cx);
    let played: Vec<(u32, f32, f32)> = cx
        .world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } => Some((*sound, *volume, *pitch)),
            _ => None,
        })
        .collect();
    let expected_played: Vec<(u32, f32, f32)> = expected
        .iter()
        .map(|name| {
            (
                crate::entity::mob::sounds::sound_id(name)
                    .unwrap_or_else(|| panic!("{name} is a registered sound event")),
                1.0,
                expected_pitch.unwrap_or(1.0),
            )
        })
        .collect();
    assert_eq!(played, expected_played, "{kind} baby={baby}");
    assert_eq!(
        cx.world.context().entity_random.next_long(),
        reference.next_long(),
        "{kind} baby={baby}: the entity-random draws"
    );
}

/// `eating()`: each horse-family kind plays its own eat sound at volume 1 with the pitch
/// `1 + (E.nextFloat() - E.nextFloat()) * 0.2` (two draws); a kind without an eating sound
/// (the skeleton horse) plays nothing and draws nothing.
#[test]
fn eating_sound_follows_the_kind_with_its_pitch_draws() {
    for (kind, baby, expected) in [
        ("minecraft:horse", false, Some("minecraft:entity.horse.eat")),
        (
            "minecraft:horse",
            true,
            Some("minecraft:entity.baby_horse.eat"),
        ),
        (
            "minecraft:donkey",
            false,
            Some("minecraft:entity.donkey.eat"),
        ),
        (
            "minecraft:donkey",
            true,
            Some("minecraft:entity.donkey.eat"),
        ),
        ("minecraft:mule", false, Some("minecraft:entity.mule.eat")),
        (
            "minecraft:zombie_horse",
            false,
            Some("minecraft:entity.zombie_horse.eat"),
        ),
        ("minecraft:skeleton_horse", false, None),
    ] {
        eating_case(kind, baby, expected);
    }
}

/// A silent donkey: the mouth opens, but no sound and no pitch draws.
#[test]
fn eating_a_silent_horse_draws_no_pitch() {
    use crate::entity::events::EntityEvent;
    use crate::util::java_random::JavaRandom;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:donkey", AT);
    world.context().entities.get_mut(id).unwrap().base.silent = true;
    world.context().entity_random = JavaRandom::new(7);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    eating(&mut cx);
    assert!(
        cx.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .all(|event| !matches!(event, EntityEvent::Sound { .. })),
        "a silent donkey plays nothing"
    );
    let mut reference = JavaRandom::new(7);
    assert_eq!(
        cx.world.context().entity_random.next_long(),
        reference.next_long(),
        "a silent donkey draws no pitch"
    );
}

/// The oracle's canonical form for the lists whose order is a JVM hash order: the entries of
/// every `attributes:[...]` and `modifiers:[...]` list sorted (`d-digests.py`'s
/// `sort_list_field`).
fn sorted_lists(line: &str) -> String {
    let mut line = line.to_owned();
    for field in ["attributes", "modifiers"] {
        line = sort_list_field(&line, field);
    }
    line
}

/// Sorts every top-level entry of each `field:[...]` list of `line`.
fn sort_list_field(line: &str, field: &str) -> String {
    let prefix = format!("{field}:[");
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(&prefix) {
        let start = at + prefix.len() - 1;
        let Some(end) = matching_bracket(&rest[start..]) else {
            break;
        };
        let mut entries = split_top(&rest[start + 1..start + end]);
        entries.sort_unstable();
        out.push_str(&rest[..at]);
        out.push_str(&prefix);
        out.push_str(&entries.join(","));
        out.push(']');
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

/// The index of the `]` matching the `[` at index 0, outside quoted strings.
fn matching_bracket(text: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '[' | '{' => depth += 1,
                ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            },
        }
    }
    None
}

/// Splits at depth 0 of `{}` and `[]`, outside quoted strings.
fn split_top(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '{' | '[' => depth += 1,
                '}' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&text[start..i]);
                    start = i + 1;
                }
                _ => {}
            },
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The horse's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_ha_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{digest, spawn_line};
    use crate::hooks::SpawnReason;
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"horse") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => crate::entity::mob::tests::a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&sorted_lists(&line)) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(checked >= 19, "the A and S lines ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn m11d_ha_tame_keys_are_the_abstract_horse_ones() {
    assert_eq!(TameKeys::ABSTRACT_HORSE.owner, "Owner");
    assert_eq!(TameKeys::ABSTRACT_HORSE.sitting, None);
    assert_eq!(TameKeys::ABSTRACT_HORSE.tame, Some("Tame"));
    let mut tame = TameData::default();
    tame.load_with(
        &Compound::new().with("Tame", true),
        TameKeys::ABSTRACT_HORSE,
    );
    assert!(tame.tame);
}

/// `BreedGolden`'s SplitMix64-style mix of a case seed and a salt.
fn mix(seed: i64, salt: i64) -> i64 {
    const M1: u64 = 0x9E37_79B9_7F4A_7C15;
    const M2: u64 = 0xBF58_476D_1CE4_E5B9;
    const M3: u64 = 0x94D0_49BB_1331_11EB;
    let mut z = seed
        .cast_unsigned()
        .wrapping_mul(M1)
        .wrapping_add(salt.cast_unsigned().wrapping_mul(M2));
    z = (z ^ (z >> 30)).wrapping_mul(M2);
    z = (z ^ (z >> 27)).wrapping_mul(M3);
    (z ^ (z >> 31)).cast_signed()
}

/// The oracle's child fields of `breed.digest`'s `horse:<seed>` cases, every field except the
/// `R` line's `ar`/`br`: `(seed, child variant, child max health, child jump strength, child
/// movement speed, the level random's next long)`. `ar`/`br` shift by design: the child's
/// constructor draws from the shared `E` in Plank (design D5) where the official jar's child
/// uses its own random; `lr` is checked because the horse's breed path draws nothing from
/// the level random.
#[allow(clippy::unreadable_literal)]
const HORSE_BREED: [(i64, i32, f64, f64, f64, u64); 64] = [
    (
        0,
        6,
        27.300613169350115,
        0.723976661655542,
        0.21320572686954237,
        0xa81a8c8cb1df6337u64,
    ),
    (
        1,
        1030,
        23.214461244216896,
        0.8514889044040068,
        0.2477458221026826,
        0x8298c9f013e56eeau64,
    ),
    (
        2,
        261,
        19.668213960484124,
        0.6261559062236972,
        0.23179946027905315,
        0x118d15fb93179260u64,
    ),
    (
        3,
        771,
        21.93862492362635,
        0.5755889838172823,
        0.18642035351968225,
        0x5b0fe4705c57d105u64,
    ),
    (
        4,
        1028,
        25.267977297303567,
        0.605082116160198,
        0.20062992443699057,
        0xb52e8bdc6654b5a6u64,
    ),
    (
        5,
        6,
        21.570537533892445,
        0.8124493436021842,
        0.23656807158935345,
        0xdfc450320f69f79au64,
    ),
    (
        6,
        1025,
        22.115256636899474,
        0.48518685330882766,
        0.24122346969181802,
        0x14cab699130e4f45u64,
    ),
    (
        7,
        1028,
        16.67857888990873,
        0.6387939542323969,
        0.1992478034439708,
        0x7c245cfeb7f32e80u64,
    ),
    (
        8,
        513,
        19.561792277720244,
        0.5933097684777418,
        0.17408018858950314,
        0x0dbb36d2f7dd41a4u64,
    ),
    (
        9,
        261,
        23.409344541999875,
        0.7305412451218307,
        0.26267471343194154,
        0x4541c0675db9d731u64,
    ),
    (
        10,
        3,
        22.560804808046573,
        0.6938952208100693,
        0.25497384890671143,
        0x5efe0ad355f3767fu64,
    ),
    (
        11,
        771,
        19.975218900631422,
        0.6240512544483324,
        0.19733471689151197,
        0x00e1fbe7da01b239u64,
    ),
    (
        12,
        772,
        19.618204086293506,
        0.5716859284817685,
        0.24790281999961541,
        0xcd6bb7f17b006303u64,
    ),
    (
        13,
        256,
        23.52646229798278,
        0.5420189889594718,
        0.1744230356209203,
        0x533ca8757fc357c7u64,
    ),
    (
        14,
        773,
        20.338760228098874,
        0.622270114731383,
        0.2011057090057938,
        0xc22770c331d222a5u64,
    ),
    (
        15,
        5,
        23.818996330219782,
        0.6551738123405122,
        0.1646213092182644,
        0xd09cb07486dd6479u64,
    ),
    (
        16,
        1029,
        24.93002957033606,
        0.7548280401179512,
        0.2670038196785252,
        0x77e183abff4fc62au64,
    ),
    (
        17,
        257,
        21.894258775064934,
        0.7052697982637656,
        0.1255549382821267,
        0x7cc854e295b45ec4u64,
    ),
    (
        18,
        516,
        26.738047020674024,
        0.5911474603435264,
        0.24782934258917677,
        0x2de75d7979dc7cc8u64,
    ),
    (
        19,
        1029,
        21.172380947262305,
        0.809416677193162,
        0.16354665745130997,
        0x6e7fd760230306abu64,
    ),
    (
        20,
        1026,
        20.748251689413866,
        0.8136605542505791,
        0.2819912516754011,
        0xd21229858033d6cdu64,
    ),
    (
        21,
        261,
        15.992922898084753,
        0.639675116453253,
        0.21041923839930232,
        0xf87c36b6e8bdb84du64,
    ),
    (
        22,
        772,
        21.527061090906145,
        0.7109024725880938,
        0.15351217748790771,
        0x11c0442a54d7f755u64,
    ),
    (
        23,
        513,
        17.84273119207088,
        0.7559477042865698,
        0.22178276436774053,
        0xa30daeb290b18bf8u64,
    ),
    (
        24,
        4,
        19.870395774341628,
        0.765101013567794,
        0.21877725231685566,
        0xba8317236823bffeu64,
    ),
    (
        25,
        514,
        21.571673804386723,
        0.45359901732801755,
        0.1616767605496697,
        0x0d6a5b9b2a880f39u64,
    ),
    (
        26,
        1026,
        22.019768480328867,
        0.6076826343004988,
        0.23013609835830498,
        0x79c8bd6448b4688cu64,
    ),
    (
        27,
        774,
        22.509747906228068,
        0.729768218086506,
        0.20961802920553158,
        0x912ff124ac75000cu64,
    ),
    (
        28,
        770,
        24.317701575641472,
        0.5927261533510675,
        0.2422890323722833,
        0x35d0982070870574u64,
    ),
    (
        29,
        262,
        18.211515749624674,
        0.6561240803387706,
        0.2047812109890992,
        0xf8795771f642240du64,
    ),
    (
        30,
        515,
        22.476105733349407,
        0.8293849702270573,
        0.218075039421957,
        0xe4279eb353e09213u64,
    ),
    (
        31,
        6,
        22.89523102783099,
        0.7869324143567875,
        0.25276953216493553,
        0x6386fca617d62698u64,
    ),
    (
        32,
        1028,
        23.088879829958447,
        0.6104147008578944,
        0.18607101774517704,
        0xd5384e70254edf96u64,
    ),
    (
        33,
        1024,
        25.34576107029157,
        0.6183671211695206,
        0.2066113595646894,
        0xa0b9baf3e932c323u64,
    ),
    (
        34,
        1026,
        24.34023806366724,
        0.5866996739163602,
        0.20715576394724924,
        0x742fae15d48719cfu64,
    ),
    (
        35,
        260,
        23.611435377807727,
        0.8326688978593917,
        0.19190122703295456,
        0xd8f03ec01ef34a03u64,
    ),
    (
        36,
        257,
        22.26416313483178,
        0.6863738663709034,
        0.1745728522393344,
        0x9baacaaf4a86689du64,
    ),
    (
        37,
        1030,
        17.36715196547575,
        0.6289052298583508,
        0.22356192572097186,
        0x0d6002e16986ae11u64,
    ),
    (
        38,
        518,
        24.08219691365342,
        0.751879234999911,
        0.20208464650427913,
        0xf74736f7970f739cu64,
    ),
    (
        39,
        256,
        18.76724268559361,
        0.7690156125009953,
        0.21101962201853167,
        0x90899b4fcb13a362u64,
    ),
    (
        40,
        1028,
        26.75264731260808,
        0.5793220727934628,
        0.18707684335777425,
        0x0d8777656fc0c327u64,
    ),
    (
        41,
        1030,
        19.77152985072399,
        0.7102731116893234,
        0.23224035933341963,
        0x7c672bae7f85f62du64,
    ),
    (
        42,
        512,
        21.667162345372816,
        0.8121422856084595,
        0.2117945130759112,
        0xbd66dd2400919fe7u64,
    ),
    (
        43,
        770,
        22.9276233235928,
        0.6748450581126787,
        0.19730981622471486,
        0x5b781d5fd3651a34u64,
    ),
    (
        44,
        768,
        25.453111849761232,
        0.7360850999779113,
        0.2280835623182022,
        0xf312ea8aabed8631u64,
    ),
    (
        45,
        514,
        24.569312238835302,
        0.6675938690492196,
        0.2513341711004004,
        0x01b6bbf7f3637940u64,
    ),
    (
        46,
        5,
        23.818917237881543,
        0.6385923952592112,
        0.21313974593164858,
        0x31a2f6d109fe9926u64,
    ),
    (
        47,
        1024,
        22.254015938836556,
        0.666781063447478,
        0.22623242798316215,
        0x4d18547e837bb41du64,
    ),
    (
        48,
        259,
        21.206795278964577,
        0.5326741745517929,
        0.20708590038626415,
        0x219ffbaa6870c3bau64,
    ),
    (
        49,
        771,
        24.155616927572662,
        0.6825401103397593,
        0.26697303059058836,
        0xfb908e5d6facd854u64,
    ),
    (
        50,
        257,
        17.669682779754783,
        0.681656968147818,
        0.22177413239554805,
        0x3a4fa9e565ee9f03u64,
    ),
    (
        51,
        256,
        28.668457949997553,
        0.7569188103658748,
        0.22486722019795227,
        0xfebe387a5910d214u64,
    ),
    (
        52,
        517,
        18.72192791729169,
        0.7970379182172855,
        0.2388287460230013,
        0x4f9ed68736ca0439u64,
    ),
    (
        53,
        1030,
        27.020023626332815,
        0.6848280198174665,
        0.20690278791327166,
        0x81c6796bf98975dau64,
    ),
    (
        54,
        1029,
        29.108892571331538,
        0.8761099119552214,
        0.20964668233345446,
        0x1f8a7d777dad9b50u64,
    ),
    (
        55,
        256,
        16.991197634810185,
        0.602834452429806,
        0.19295484066453675,
        0x5265ec38a508bcfau64,
    ),
    (
        56,
        1028,
        22.74815245687775,
        0.7582538515644748,
        0.22507990682017204,
        0x3e3c94898750c10cu64,
    ),
    (
        57,
        258,
        21.198825957745736,
        0.7793801013695056,
        0.20936480177517136,
        0xd50a8f354e90681cu64,
    ),
    (
        58,
        774,
        27.02002298408502,
        0.6503471765599872,
        0.2323034483517638,
        0xfc0ef3711831d688u64,
    ),
    (
        59,
        770,
        20.347088668259055,
        0.8150032698925433,
        0.2845890586678874,
        0x09f00abe38b4e613u64,
    ),
    (
        60,
        774,
        23.52094161178797,
        0.6298058090219674,
        0.17573265244780728,
        0x50772f4b41abacacu64,
    ),
    (
        61,
        768,
        23.09903157383558,
        0.7251433712677384,
        0.26013054981633543,
        0xdedb85029e9ccdbau64,
    ),
    (
        62,
        257,
        26.020397458544203,
        0.624812077175578,
        0.16489128544553233,
        0x15ed86fe1f44711cu64,
    ),
    (
        63,
        514,
        27.071418140950463,
        0.8342607250547175,
        0.18571780236604934,
        0x325b3cc95e58af6du64,
    ),
];

/// The oracle's horse breed cases: the two parents finalized like the harness (the level
/// random seeded per case, a fresh group each), then the breed path with the case's entity
/// and level seeds. Every child field except the `R` line's `ar`/`br` is compared.
#[test]
fn m11d_ha_breed_fields_match_the_oracle() {
    use crate::entity::mob::{breeding, spawn};
    use crate::entity::players::NoPlayers;
    use crate::hooks::SpawnReason;
    for (seed, variant, health, jump, speed, expected_lr) in HORSE_BREED {
        let mut world = MemoryWorld::new();
        world.context().random = LegacyRandom::new(mix(seed, 4));
        let mut ids = Vec::new();
        for x in [72.5, 74.5] {
            let mut entity = spawn::create(&mut world, horse_type(), Vec3::new(x, 64.0, 72.5));
            let mut group = crate::entity::mob::spawn::SpawnGroupData::default();
            spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Breeding, &mut group);
            ids.push(spawn::add_mob(&mut world, entity, SpawnReason::Breeding).unwrap());
        }
        for &id in &ids {
            let crate::entity::EntityKind::Mob(mob) =
                &mut world.context().entities.get_mut(id).unwrap().kind
            else {
                panic!()
            };
            let Species::Horse(data) = &mut mob.species else {
                panic!()
            };
            // The harness's configure: tamed on even seeds.
            data.tame.tame = seed % 2 == 0;
            mob.mob.ageable.as_mut().unwrap().in_love = 600;
        }
        world.context().entity_random = crate::util::java_random::JavaRandom::new(mix(seed, 1));
        world.context().random = LegacyRandom::new(mix(seed, 3));
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ids[0],
        };
        let child = breeding::spawn_child(&mut cx, ids[1]).expect("a child");
        let entity = cx.world.context_ref().entities.get(child).unwrap();
        let crate::entity::EntityKind::Mob(child_mob) = &entity.kind else {
            panic!()
        };
        let Species::Horse(data) = &child_mob.species else {
            panic!()
        };
        assert_eq!(data.variant, Some(variant), "seed {seed}");
        assert_eq!(
            child_mob.living.attributes.base("minecraft:max_health"),
            health,
            "seed {seed}"
        );
        assert_eq!(
            child_mob.living.attributes.base("minecraft:jump_strength"),
            jump,
            "seed {seed}"
        );
        assert_eq!(
            child_mob.living.attributes.base("minecraft:movement_speed"),
            speed,
            "seed {seed}"
        );
        let lr = cx
            .world
            .context_ref()
            .random
            .clone()
            .next_long()
            .cast_unsigned();
        assert_eq!(lr, expected_lr, "seed {seed}: the level random");
    }
}

#[test]
fn m11d_ha_horse_menu_shows_the_equipment() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!()
        };
        mob.mob.equipment.set(
            EquipmentSlot::Saddle,
            ItemStack::of(item("minecraft:saddle"), 1),
        );
        mob.mob.equipment.set(
            EquipmentSlot::Body,
            ItemStack::of(item("minecraft:iron_horse_armor"), 1),
        );
    }
    let mut players = world.memory_players().clone();
    let cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let menu = horse_menu(&cx, 7).unwrap();
    assert_eq!(menu.container_id(), 7);
    assert_eq!(
        menu.local[crate::menu::horse::SLOT_SADDLE].stack(),
        Some(&ItemStack::of(item("minecraft:saddle"), 1))
    );
    assert_eq!(
        menu.local[crate::menu::horse::SLOT_BODY_ARMOR].stack(),
        Some(&ItemStack::of(item("minecraft:iron_horse_armor"), 1))
    );
}

#[test]
fn m11d_ha_breeding_a_donkey_makes_a_mule() {
    use crate::entity::mob::breeding::BreedOffspring;
    use crate::entity::players::NoPlayers;
    let mut world = MemoryWorld::new();
    let horse = world.add_mob("minecraft:horse", AT);
    let donkey = world.add_mob("minecraft:donkey", Vec3::new(2.5, 64.0, 8.5));
    world.seed_randoms(42, 0, 0);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: horse,
    };
    let child = get_breed_offspring(&mut cx, donkey);
    let BreedOffspring::Child(child) = child else {
        panic!("a mule child")
    };
    let crate::entity::EntityKind::Mob(child) = &child.kind else {
        panic!()
    };
    assert!(matches!(child.species, Species::Mule(_)));
}

#[test]
fn m11d_ha_horse_group_shares_the_colour() {
    use crate::entity::mob::spawn::{self, SpawnGroupData};
    use crate::hooks::SpawnReason;
    let mut world = MemoryWorld::new();
    world.seed_randoms(0, 0, 0);
    let mut group = SpawnGroupData::default();
    let mut variants = Vec::new();
    for i in 0..3 {
        let mut entity = spawn::create(
            &mut world,
            horse_type(),
            Vec3::new(8.5 + f64::from(i), 64.0, 8.5),
        );
        spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Natural, &mut group);
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            panic!()
        };
        let Species::Horse(data) = &mob.species else {
            panic!()
        };
        variants.push(data.variant.unwrap());
    }
    let colours: Vec<i32> = variants.iter().copied().map(variant_colour).collect();
    assert_eq!(colours[1], colours[0], "the herd shares the colour");
    assert_eq!(colours[2], colours[0]);
    assert_eq!(group.horse.unwrap().variant, colours[0]);
    assert_eq!(
        group.ageable.unwrap().baby_chance,
        0.05,
        "HorseGroupData is AgeableMobGroupData(true)"
    );
}

#[test]
fn m11d_ha_body_slot_takes_armour_durability() {
    use crate::living::damage::DamageSource;
    // Horse armour itself is not damageable in 26.3 (`damage_on_hurt` false), but the hurt
    // path must still reach the body slot: the wolf armour (a damageable body item) stands in.
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    {
        let crate::entity::EntityKind::Mob(mob) =
            &mut world.context().entities.get_mut(id).unwrap().kind
        else {
            panic!()
        };
        mob.mob.equipment.set(
            EquipmentSlot::Body,
            ItemStack::of(item("minecraft:wolf_armor"), 1),
        );
    }
    let source = DamageSource::of("minecraft:mob_attack");
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 5.0);
    assert!(outcome.hurt, "{outcome:?}");
    let crate::entity::EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!()
    };
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Body).damage(),
        1,
        "max(1, 5 / 4)"
    );
}

#[test]
fn m11d_ha_death_drops_the_horse_inventory() {
    use crate::living::damage::DamageSource;
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |data| {
        data.inventory.set(
            0,
            plank_items::ItemSlot::from_stack(ItemStack::of(item("minecraft:diamond"), 2)),
        );
    });
    let source = DamageSource::of("minecraft:generic");
    let drops = crate::entity::mob::drops::capture(&mut world, id, &source, None);
    assert!(
        drops
            .items
            .iter()
            .any(|stack| stack.item() == item("minecraft:diamond") && stack.count() == 2),
        "{:?}",
        drops.items
    );
}

#[test]
fn m11d_ha_legacy_equipment_keys_load() {
    use crate::entity::mob::nbt;
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    let mut saved = {
        let entity = world.context_ref().entities.get(id).unwrap();
        crate::entity::nbt::encode(entity).unwrap()
    };
    // An old world's equipment keys, in their pre-equipment-compound form.
    saved.insert(
        "SaddleItem",
        ItemStack::of(item("minecraft:saddle"), 1).to_nbt().unwrap(),
    );
    saved.insert(
        "ArmorItem",
        ItemStack::of(item("minecraft:iron_horse_armor"), 1)
            .to_nbt()
            .unwrap(),
    );
    let mut random = crate::util::java_random::JavaRandom::new(0);
    let loaded =
        nbt::decode(&saved, "minecraft:horse", horse_type(), &mut random).expect("a horse decodes");
    let crate::entity::EntityKind::Mob(mob) = &loaded.kind else {
        panic!()
    };
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Saddle).item(),
        item("minecraft:saddle")
    );
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Body).item(),
        item("minecraft:iron_horse_armor")
    );
}

/// The synched flags byte the tracker would send next for the horse `id`.
fn sent_flags(world: &mut MemoryWorld, id: i32) -> Option<u8> {
    let entity = world.context().entities.get_mut(id).unwrap();
    let type_id = entity.base.type_id;
    let slot = index(type_id, "DATA_ID_FLAGS").unwrap();
    entity
        .base
        .data
        .pack_dirty_typed(type_id)
        .into_iter()
        .find_map(|(i, value)| match value {
            DataValue::Byte(flags) if i == slot => Some(flags),
            _ => None,
        })
}

/// A rear lasts 20 ticks and the cleared flag is resent (as an explicit zero byte, not left
/// out of the dirty values).
#[test]
fn rearing_clears_and_resends_the_flag() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    stand_if_possible(&mut cx);
    assert_eq!(sent_flags(&mut world, id), Some(FLAG_STANDING));
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    for _ in 0..19 {
        post_tick(&mut cx);
    }
    assert!(horse_of(cx.world, id).is_standing());
    post_tick(&mut cx);
    assert!(!horse_of(cx.world, id).is_standing());
    assert_eq!(sent_flags(&mut world, id), Some(0));
}

/// Grazing stops after 51 steps and the cleared eating flag is resent.
#[test]
fn grazing_clears_and_resends_the_flag() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |h| h.eating = true);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    for _ in 0..50 {
        ai_step(&mut cx);
    }
    assert!(horse_of(cx.world, id).eating);
    ai_step(&mut cx);
    assert!(!horse_of(cx.world, id).eating);
    assert_eq!(horse_of(cx.world, id).eating_counter, 0);
    assert_eq!(sent_flags(&mut world, id), Some(0));
}

/// A tick writes the synched flags only when the mouth shuts or the rear ends: a flag that
/// changed without them waits.
#[test]
fn post_tick_refreshes_the_flags_only_when_a_pose_ends() {
    for (mouth_counter, stand_counter, refreshed) in
        [(0, 0, false), (29, 2, false), (30, 0, true), (0, 1, true)]
    {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:horse", AT);
        edit_horse(&mut world, id, |h| {
            h.mouth_counter = mouth_counter;
            h.open_mouth = mouth_counter > 0;
            h.stand_counter = stand_counter;
            h.tail_counter = 8;
            h.eating = true;
        });
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        post_tick(&mut cx);
        assert_eq!(
            sent_flags(&mut world, id),
            refreshed.then_some(FLAG_EATING),
            "mouth {mouth_counter}, stand {stand_counter}"
        );
    }
}

/// The open mouth closes on the 30th tick and the clear is resent.
#[test]
fn open_mouth_clears_and_resends_the_flag() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    open_mouth(&mut cx);
    assert_eq!(sent_flags(&mut world, id), Some(FLAG_OPEN_MOUTH));
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    for _ in 0..29 {
        post_tick(&mut cx);
    }
    assert!(horse_of(cx.world, id).open_mouth);
    post_tick(&mut cx);
    assert!(!horse_of(cx.world, id).open_mouth);
    assert_eq!(sent_flags(&mut world, id), Some(0));
}

/// `makeMad` on a rearing horse does nothing (vanilla's `!isStanding()` guard); rearing also
/// ends grazing.
#[test]
fn make_mad_skips_a_rearing_horse_and_rearing_stops_grazing() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |h| {
        h.stand_counter = 5;
    });
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    make_mad(&mut cx);
    assert_eq!(horse_of(cx.world, id).stand_counter, 5);
    edit_horse(&mut *cx.world, id, |h| {
        h.stand_counter = 0;
        h.eating = true;
    });
    stand_if_possible(&mut cx);
    assert!(!horse_of(cx.world, id).eating);
    assert_eq!(horse_of(cx.world, id).stand_counter, 20);
}

/// `AbstractHorse.playStepSound`: wood steps on wooden blocks, the plain step elsewhere,
/// gallop sounds while ridden (`counter > 5` every third step), nothing on liquid; the
/// llama steps with its own sound. The wooden test is the 26.3 sound-type list and 26.4's
/// `#sounds_wooden` set, which name the same five sets.
#[test]
fn horse_step_sounds_by_block_and_gallop() {
    use plank_types::BlockPos;

    use crate::entity::events::EntityEvent;

    fn sounds(world: &MemoryWorld) -> Vec<(u32, f32, f32)> {
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter_map(|event| match event {
                EntityEvent::Sound {
                    sound,
                    volume,
                    pitch,
                    ..
                } => Some((*sound, *volume, *pitch)),
                _ => None,
            })
            .collect()
    }
    fn sound_id(name: &str) -> u32 {
        crate::blocks::sign::sound_id(name).unwrap()
    }
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let id = world.add_mob("minecraft:horse", AT);
            let planks = plank_data::blocks::default_state("minecraft:oak_planks").unwrap();
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            let water = plank_data::blocks::default_state("minecraft:water").unwrap();
            let at = BlockPos::new(8, 63, 8);
            // Unridden on wood: the wooden step at the block's volume and pitch.
            play_step_sound(&mut world, id, at, planks);
            let wood = plank_data::physics::state(planks).unwrap().sound_type();
            assert_eq!(
                sounds(&world),
                vec![(
                    sound_id("minecraft:entity.horse.step_wood"),
                    wood.volume * 0.15,
                    wood.pitch
                )],
                "{version:?} wood step"
            );
            world.context().events.entities.take();
            // Unridden on stone: the plain step.
            play_step_sound(&mut world, id, at, stone);
            let stone_sound = plank_data::physics::state(stone).unwrap().sound_type();
            assert_eq!(
                sounds(&world),
                vec![(
                    sound_id("minecraft:entity.horse.step"),
                    stone_sound.volume * 0.15,
                    stone_sound.pitch
                )],
                "{version:?} stone step"
            );
            world.context().events.entities.take();
            // On liquid: nothing, and the gallop counter does not move.
            play_step_sound(&mut world, id, at, water);
            assert!(sounds(&world).is_empty(), "{version:?} liquid");
            // Ridden: the counter runs; the fifth step is wood, the sixth (counter 6) gallops,
            // the seventh is silent.
            world
                .context()
                .entities
                .get_mut(id)
                .unwrap()
                .base
                .passenger_ids
                .push(PLAYER);
            edit_horse(&mut world, id, |h| h.gallop_sound_counter = 4);
            play_step_sound(&mut world, id, at, stone);
            assert_eq!(horse_of(&world, id).gallop_sound_counter, 5);
            assert_eq!(
                sounds(&world)[0].0,
                sound_id("minecraft:entity.horse.step_wood"),
                "{version:?} gallop warm-up is wood"
            );
            world.context().events.entities.take();
            play_step_sound(&mut world, id, at, stone);
            assert_eq!(horse_of(&world, id).gallop_sound_counter, 6);
            assert_eq!(
                sounds(&world)[0].0,
                sound_id("minecraft:entity.horse.gallop"),
                "{version:?} sixth step gallops"
            );
            world.context().events.entities.take();
            play_step_sound(&mut world, id, at, stone);
            assert_eq!(horse_of(&world, id).gallop_sound_counter, 7);
            assert!(sounds(&world).is_empty(), "{version:?} seventh step silent");
            // A llama steps with its own sound whatever the block.
            let llama = world.add_mob("minecraft:llama", AT);
            play_step_sound(&mut world, llama, at, planks);
            assert_eq!(
                sounds(&world),
                vec![(sound_id("minecraft:entity.llama.step"), 0.15, 1.0)],
                "{version:?} llama step"
            );
        });
    }
}

/// 26.4 `AbstractHorse.tickRidden`: the rider's client input resets the gallop sound
/// counter (not forward, or backward); 26.3 never resets it on the server.
#[test]
fn gallop_counter_resets_on_client_input_in_26_4() {
    use plank_data::{GameVersion, game_data};

    for (version, resets) in [(GameVersion::V26_3, false), (GameVersion::V26_4, true)] {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
            let id = world.add_mob("minecraft:horse", AT);
            edit_horse(&mut world, id, |h| h.gallop_sound_counter = 7);
            let mut players = world.memory_players().clone();
            players.set_ride_input(
                PLAYER,
                crate::entity::riding::RideInput {
                    backward: true,
                    ..Default::default()
                },
            );
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            tick_ridden(&mut cx, PLAYER);
            assert_eq!(
                horse_of(cx.world, id).gallop_sound_counter,
                if resets { 0 } else { 7 },
                "{version:?}"
            );
        });
    }
}

/// `sprintCounter` is gone in 26.4: the post-tick counter no longer advances.
#[test]
fn sprint_counter_only_advances_in_26_3() {
    use plank_data::{GameVersion, game_data};

    for (version, expected) in [(GameVersion::V26_3, 2), (GameVersion::V26_4, 1)] {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let id = world.add_mob("minecraft:horse", AT);
            edit_horse(&mut world, id, |h| h.sprint_counter = 1);
            let mut players = world.memory_players().clone();
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            post_tick(&mut cx);
            assert_eq!(
                horse_of(cx.world, id).sprint_counter,
                expected,
                "{version:?}"
            );
        });
    }
}

/// `AbstractHorse.tickRidden` on a server: 26.3 never resets the gallop counter (that
/// branch is the client's); 26.4 resets it from the rider's last client input (not
/// forward, or backward).
#[test]
fn gallop_counter_reset_reads_only_the_client_input_in_26_4() {
    use plank_data::{GameVersion, game_data};

    // Version, client forward, client backward, resets.
    for (version, forward, backward, resets) in [
        (GameVersion::V26_3, true, false, false),
        (GameVersion::V26_3, false, true, false),
        (GameVersion::V26_4, true, false, false),
        (GameVersion::V26_4, false, false, true),
        (GameVersion::V26_4, true, true, true),
    ] {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
            let id = world.add_mob("minecraft:horse", AT);
            edit_horse(&mut world, id, |h| h.gallop_sound_counter = 7);
            let mut players = world.memory_players().clone();
            players.set_ride_input(
                PLAYER,
                crate::entity::riding::RideInput {
                    forward,
                    backward,
                    ..Default::default()
                },
            );
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            tick_ridden(&mut cx, PLAYER);
            assert_eq!(
                horse_of(cx.world, id).gallop_sound_counter,
                if resets { 0 } else { 7 },
                "{version:?} forward={forward} backward={backward}"
            );
        });
    }
}

/// `AbstractHorse.handleEating`: a used food is an `eat` event; an unused one posts nothing
/// and a llama's meal is only the player's click.
#[test]
fn feeding_a_horse_by_hand_posts_eat() {
    use crate::interaction::place_context::Hand;
    use crate::world::game_event::GameEvent;

    let feed = |kind: &str, food: &str, tame: bool| -> Vec<GameEvent> {
        let mut world = MemoryWorld::new();
        let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
        facts.hands[0] = item(food);
        world.add_player(facts);
        let id = world.add_mob(kind, AT);
        if tame {
            edit_horse(&mut world, id, |data| data.tame.tame = true);
        }
        world.listen(plank_types::BlockPos::new(8, 64, 8), 16);
        world.take_game_events();
        let mut players = world.memory_players().clone();
        kinds_interact(
            &mut MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            },
            Hand::Main,
        );
        world
            .take_game_events()
            .iter()
            .map(|post| {
                assert_eq!(post.origin, AT);
                // The meal is the horse's, the click the player's.
                let source = if post.event == GameEvent::ENTITY_INTERACT {
                    crate::entity::EntityRef::Player(PLAYER)
                } else {
                    crate::entity::EntityRef::Stored(id)
                };
                assert_eq!(post.context.source, Some(source));
                post.event
            })
            .collect()
    };
    assert_eq!(
        feed("minecraft:horse", "minecraft:wheat", false),
        [GameEvent::EAT, GameEvent::ENTITY_INTERACT]
    );
    assert_eq!(
        feed("minecraft:horse", "minecraft:wheat", true),
        [],
        "tamed, grown and at full health"
    );
    assert_eq!(
        feed("minecraft:llama", "minecraft:hay_block", false),
        [GameEvent::ENTITY_INTERACT]
    );
}

/// `makeMad`: each mount rears with its own angry sound; the skeleton horse rears in
/// silence and draws no pitch.
#[test]
fn each_mount_has_its_angry_sound() {
    use crate::entity::events::EntityEvent;
    use crate::interaction::place_context::Hand;

    for (kind, baby, angry) in [
        ("horse", false, Some("minecraft:entity.horse.angry")),
        ("horse", true, Some("minecraft:entity.baby_horse.angry")),
        ("donkey", false, Some("minecraft:entity.donkey.angry")),
        ("donkey", true, Some("minecraft:entity.donkey.angry")),
        ("mule", false, Some("minecraft:entity.mule.angry")),
        (
            "zombie_horse",
            false,
            Some("minecraft:entity.zombie_horse.angry"),
        ),
        ("skeleton_horse", false, None),
    ] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{kind}"), AT);
        if baby && let Some(entity) = world.context().entities.get_mut(id) {
            crate::entity::mob::breeding::set_age_of(entity, -24_000);
        }
        world.context().events.entities.take();
        let before = world.context().entity_random.clone();
        let mut players = world.memory_players().clone();
        make_mad(&mut MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        });
        let heard: Vec<u32> = world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .filter_map(|event| match event {
                EntityEvent::Sound { sound, .. } => Some(sound),
                _ => None,
            })
            .collect();
        let expected: Vec<u32> = angry
            .into_iter()
            .map(|name| crate::blocks::sign::sound_id(name).unwrap())
            .collect();
        assert_eq!(heard, expected, "{kind} baby {baby}");
        if angry.is_none() {
            assert_eq!(world.context().entity_random, before, "{kind}: no draws");
        }
    }

    // The interaction that angers an untamed horse reaches it.
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:stick");
    world.add_player(facts);
    let id = world.add_mob("minecraft:horse", AT);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert!(kinds_interact(&mut cx, Hand::Main).consumes_action());
    assert_eq!(horse_of(cx.world, id).stand_counter, 20);
}

/// `Horse.playGallopSound`: each gallop beat draws `nextInt(10)` and on 0 a plain horse
/// breathes; a donkey draws nothing, a silent horse draws and stays quiet.
#[test]
fn a_galloping_horse_sometimes_breathes() {
    use crate::entity::events::EntityEvent;
    use crate::util::java_random::JavaRandom;

    let sound = |name: &str| crate::blocks::sign::sound_id(name).unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let stone_type = plank_data::physics::state(stone).unwrap().sound_type();
    let at = plank_types::BlockPos::new(8, 63, 8);
    let gallop = |kind: &str, baby: bool, silent: bool, seed: i64| {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{kind}"), AT);
        let entity = world.context().entities.get_mut(id).unwrap();
        if baby {
            crate::entity::mob::breeding::set_age_of(entity, -24_000);
        }
        entity.base.silent = silent;
        entity.base.passenger_ids.push(PLAYER);
        if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
            abstract_horse::with_horse_mut(mob, |h| {
                h.can_gallop = true;
                h.gallop_sound_counter = 5;
            });
        }
        world.context().events.entities.take();
        world.context().entity_random = JavaRandom::new(seed);
        play_step_sound(&mut world, id, at, stone);
        let heard: Vec<(u32, f32, f32)> = world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .filter_map(|event| match event {
                EntityEvent::Sound {
                    sound,
                    volume,
                    pitch,
                    ..
                } => Some((sound, volume, pitch)),
                _ => None,
            })
            .collect();
        (heard, world.context().entity_random.clone())
    };
    let breathes = seed_for(10, 0);
    let holds = seed_for(10, 1);
    let after_one = |seed: i64| {
        let mut random = JavaRandom::new(seed);
        random.next_int(10);
        random
    };
    let beat = (
        sound("minecraft:entity.horse.gallop"),
        stone_type.volume * 0.15,
        stone_type.pitch,
    );
    for (baby, name) in [
        (false, "minecraft:entity.horse.breathe"),
        (true, "minecraft:entity.baby_horse.breathe"),
    ] {
        let (heard, random) = gallop("horse", baby, false, breathes);
        let breath = (sound(name), stone_type.volume * 0.6, stone_type.pitch);
        assert_eq!(heard, [beat, breath], "baby {baby}");
        assert_eq!(random, after_one(breathes));
    }
    let (heard, random) = gallop("horse", false, false, holds);
    assert_eq!(heard, [beat]);
    assert_eq!(random, after_one(holds));
    let (heard, random) = gallop("horse", false, true, breathes);
    assert!(heard.is_empty());
    assert_eq!(random, after_one(breathes));
    let (_, random) = gallop("donkey", false, false, breathes);
    assert_eq!(random, JavaRandom::new(breathes));
}

/// `tameWithName` awards the taming criterion to the player who tamed the horse.
#[test]
fn taming_awards_the_criterion_to_the_tamer() {
    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
    let id = world.add_mob("minecraft:horse", AT);
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    tame_with_name(&mut cx, PLAYER);
    assert_eq!(
        awards.log.lock().unwrap().clone(),
        [format!("tamed_animal:{PLAYER}:minecraft:horse")]
    );
    assert!(horse_of(&world, id).is_tamed());
    assert_eq!(entity_events(&world), [7]);
}

/// One `AbstractHorse.tick`: the counters wrap past their limits and the three animations
/// step with their exact single-float arithmetic, on a grazing and on a rearing horse.
#[test]
fn post_tick_steps_counters_and_animations_exactly() {
    for rearing in [false, true] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:horse", AT);
        edit_horse(&mut world, id, |h| {
            h.mouth_counter = 30;
            h.open_mouth = true;
            h.stand_counter = if rearing { 3 } else { 0 };
            h.tail_counter = 8;
            h.sprint_counter = 300;
            h.eating = true;
            h.eat_anim = 0.3;
            h.stand_anim = 0.7;
            h.mouth_anim = 0.6;
        });
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        post_tick(&mut cx);
        let h = horse_of(&world, id);
        assert_eq!(
            (h.mouth_counter, h.tail_counter, h.sprint_counter),
            (0, 0, 0)
        );
        assert!(!h.open_mouth);
        // The mouth closed before its animation ran.
        let mouth = 0.6_f32 + ((0.0 - 0.6_f32) * 0.7 - 0.05);
        assert_eq!(h.mouth_anim_o.to_bits(), 0.6_f32.to_bits());
        assert_eq!(h.mouth_anim.to_bits(), mouth.max(0.0).to_bits());
        if rearing {
            assert_eq!(h.stand_counter, 2);
            assert_eq!((h.eat_anim, h.eat_anim_o), (0.0, 0.0));
            let stand = 0.7_f32 + ((1.0 - 0.7_f32) * 0.4 + 0.05);
            assert_eq!(h.stand_anim.to_bits(), stand.min(1.0).to_bits());
        } else {
            let eat = 0.3_f32 + ((1.0 - 0.3_f32) * 0.4 + 0.05);
            assert_eq!(h.eat_anim_o.to_bits(), 0.3_f32.to_bits());
            assert_eq!(h.eat_anim.to_bits(), eat.min(1.0).to_bits());
            let stand = 0.7_f32 + ((0.8 * 0.7_f32 * 0.7 * 0.7 - 0.7) * 0.6 - 0.05);
            assert_eq!(h.stand_anim.to_bits(), stand.max(0.0).to_bits());
        }
        assert_eq!(h.stand_anim_o.to_bits(), 0.7_f32.to_bits());
    }
}

/// `AbstractHorse.aiStep`: the heal draw comes before the grazing draw, grazing starts only
/// on grass for a horse that carries nobody, and the new episode counts in the same step.
#[test]
fn ai_step_draws_the_heal_before_the_grazing() {
    let seed = (0..100_000)
        .find(|seed| {
            let mut random = crate::util::java_random::JavaRandom::new(*seed);
            random.next_int(900) == 0 && random.next_int(300) != 0
        })
        .expect("a healing seed");
    let grazing_seed = (0..100_000)
        .find(|seed| {
            let mut random = crate::util::java_random::JavaRandom::new(*seed);
            random.next_int(900) != 0 && random.next_int(300) == 0
        })
        .expect("a grazing seed");
    for (seed, carried) in [(seed, false), (grazing_seed, false), (grazing_seed, true)] {
        let mut world = MemoryWorld::new();
        let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
        world.put(plank_types::BlockPos::new(8, 63, 8), grass);
        let id = world.add_mob("minecraft:horse", AT);
        let full = {
            let entity = world.context().entities.get_mut(id).unwrap();
            if carried {
                entity.base.passenger_ids.push(PLAYER);
            }
            let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("not a mob");
            };
            let full = mob.living.health;
            mob.living.health = full - 2.0;
            full
        };
        world.context().entity_random = crate::util::java_random::JavaRandom::new(seed);
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        ai_step(&mut cx);
        let mut expected = crate::util::java_random::JavaRandom::new(seed);
        let healed = expected.next_int(900) == 0;
        let grazes = !carried && expected.next_int(300) == 0;
        assert_eq!(world.context_ref().entity_random, expected);
        let horse = horse_of(&world, id);
        assert_eq!(
            (horse.eating, horse.eating_counter),
            (grazes, i32::from(grazes))
        );
        let crate::entity::EntityKind::Mob(mob) =
            &world.context_ref().entities.get(id).unwrap().kind
        else {
            panic!("not a mob");
        };
        assert_eq!(
            mob.living.health,
            if healed { full - 1.0 } else { full - 2.0 }
        );
    }
}
