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
    assert_eq!(jump, 0.741_606_722_669_974_4);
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
    let mut mob = MobCtx {
        world,
        players,
        id,
    };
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
    assert!(with_horse_ai(
        &mut world,
        &mut players,
        id,
        &mut ai,
        |cx| goal.can_use(cx)
    ));
    assert_eq!(goal.next_stand, -goals::AMBIENT_STAND_INTERVAL);
    with_horse_ai(&mut world, &mut players, id, &mut ai, |cx| goal.start(cx));
    assert_eq!(horse_of(&world, id).stand_counter, 20);
    assert!(horse_of(&world, id).is_standing());
}


#[test]
fn m11d_ha_ridden_input_halves_sideways_and_quarters_backwards() {
    use crate::entity::riding::RideInput;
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
    }
    let crate::entity::EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!()
    };
    let input = RideInput {
        forward: true,
        right: true,
        ..RideInput::default()
    };
    assert_eq!(ridden_input(mob.as_ref(), input), Vec3::new(0.5, 0.0, 1.0));
    let input = RideInput {
        backward: true,
        left: true,
        ..RideInput::default()
    };
    assert_eq!(
        ridden_input(mob.as_ref(), input),
        Vec3::new(-0.5, 0.0, -0.25)
    );
}

#[test]
fn m11d_ha_unsaddled_horse_is_not_steered() {
    use crate::entity::riding::RideInput;
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    let crate::entity::EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!()
    };
    let input = RideInput {
        forward: true,
        ..RideInput::default()
    };
    assert_eq!(ridden_input(mob.as_ref(), input), Vec3::ZERO);
    assert_eq!(ridden_speed(mob), 0.0);
}

#[test]
fn m11d_ha_jump_bar_hooks_charge_and_launch() {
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
    on_player_jump(&mut cx, 90);
    assert_eq!(
        horse_of(cx.world, id).player_jump_pending_scale,
        1.0,
        "a full charge"
    );
    handle_start_jump(&mut cx, 1.0);
    assert!(horse_of(cx.world, id).is_standing());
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

#[test]
fn m11d_ha_jump_impulse_uses_the_jump_strength() {
    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
    let id = world.add_mob("minecraft:horse", AT);
    edit_horse(&mut world, id, |data| {
        data.tame.tame = true;
        data.player_jump_pending_scale = 1.0;
    });
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.on_ground = true;
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!()
        };
        mob.mob.equipment.set(
            EquipmentSlot::Saddle,
            ItemStack::of(item("minecraft:saddle"), 1),
        );
    }
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    // The player faces yaw 0, so the forward push is +z.
    tick_ridden(&mut cx, PLAYER, Vec3::new(0.0, 0.0, 1.0));
    let motion = cx.base().motion;
    assert_eq!(
        motion.y,
        f64::from(0.7_f32),
        "the jump strength in the open air"
    );
    assert_eq!(motion.z, f64::from(0.4_f32));
    assert_eq!(motion.x, 0.0);
    assert_eq!(horse_of(cx.world, id).player_jump_pending_scale, 0.0);
}

#[test]
#[allow(clippy::too_many_lines, reason = "one end-to-end breeding case")]
fn m11d_ha_breeding_mixes_the_parents() {
    use crate::entity::mob::breeding::BreedOffspring;
    use crate::entity::players::NoPlayers;
    let mut world = MemoryWorld::new();
    let a = world.add_mob("minecraft:horse", AT);
    let b = world.add_mob("minecraft:horse", Vec3::new(2.5, 64.0, 8.5));
    let parents = [
        (
            a,
            packed_variant(2, 0),
            28.0,
            0.745_588_217_450_887_3,
            0.194_296_981_840_304_08,
        ),
        (
            b,
            packed_variant(6, 1),
            22.0,
            0.705_403_961_982_148_7,
            0.164_803_921_759_099_44,
        ),
    ];
    for (id, variant, health, jump, speed) in parents {
        let entity = world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!()
        };
        let Species::Horse(data) = &mut mob.species else {
            panic!()
        };
        data.variant = Some(variant);
        mob.living
            .attributes
            .set_base("minecraft:max_health", health);
        mob.living
            .attributes
            .set_base("minecraft:jump_strength", jump);
        mob.living
            .attributes
            .set_base("minecraft:movement_speed", speed);
        mob.mob.ageable.as_mut().unwrap().in_love = 600;
    }
    // A seed whose variant draws (after the child's constructor draws) take the first parent's.
    let chosen = (0..1000)
        .find(|seed| {
            let mut probe = crate::util::java_random::JavaRandom::new(*seed);
            crate::util::uuid::insecure_uuid(&mut probe);
            probe.next_float();
            probe.next_int(9) < 4 && probe.next_int(5) < 2
        })
        .unwrap();
    world.seed_randoms(chosen, 0, 0);
    // The expected offspring, replayed from a copy of E: the child's constructor, the two
    // variant draws, then the three attributes in vanilla's order.
    let mut expected = world.context_ref().entity_random.clone();
    crate::util::uuid::insecure_uuid(&mut expected);
    expected.next_float();
    assert!(expected.next_int(9) < 4);
    assert!(expected.next_int(5) < 2);
    let health = abstract_horse::create_offspring_attribute(
        28.0,
        22.0,
        abstract_horse::MIN_HEALTH,
        abstract_horse::MAX_HEALTH,
        || expected.next_double(),
    );
    let jump = abstract_horse::create_offspring_attribute(
        0.745_588_217_450_887_3,
        0.705_403_961_982_148_7,
        abstract_horse::MIN_JUMP_STRENGTH,
        abstract_horse::MAX_JUMP_STRENGTH,
        || expected.next_double(),
    );
    let speed = abstract_horse::create_offspring_attribute(
        0.194_296_981_840_304_08,
        0.164_803_921_759_099_44,
        abstract_horse::MIN_MOVEMENT_SPEED,
        abstract_horse::MAX_MOVEMENT_SPEED,
        || expected.next_double(),
    );
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: a,
    };
    let child = get_breed_offspring(&mut cx, b);
    let BreedOffspring::Child(child) = child else {
        panic!("a horse child")
    };
    let crate::entity::EntityKind::Mob(child) = &child.kind else {
        panic!()
    };
    let Species::Horse(data) = &child.species else {
        panic!()
    };
    assert_eq!(
        data.variant,
        Some(packed_variant(2, 0)),
        "the first parent's colour and markings"
    );
    assert_eq!(child.living.attributes.base("minecraft:max_health"), health);
    assert_eq!(
        child.living.attributes.base("minecraft:jump_strength"),
        jump
    );
    assert_eq!(
        child.living.attributes.base("minecraft:movement_speed"),
        speed
    );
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
