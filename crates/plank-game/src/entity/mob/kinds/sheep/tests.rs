//! WPS's sheep tests: goals, the codec, the spawn colour draw, colour mixing, shearing, dyeing,
//! eating and the colour-dependent death loot.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::{ItemId, ItemStack};
use plank_nbt::Tag;
use plank_types::{BlockPos, Vec3};

use super::super::super::species::{SheepData, Species};
use super::{SHEARING_SEQUENCE, mixed_color, random_color};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::eat_block::EatBlockGoal;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::nbt::{Decoded, decode_with, encode};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::events::WorldEvent;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;
const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn harness() -> Harness {
    Harness::new("minecraft:sheep", AT)
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn sheep(h: &mut Harness) -> SheepData {
    plank_mojang::testing::install_registries().expect("official server jar");
    match &mob(h).species {
        Species::Sheep(sheep) => *sheep,
        _ => unreachable!(),
    }
}

fn set_sheep(h: &mut Harness, data: SheepData) {
    if let Species::Sheep(sheep) = &mut mob(h).species {
        *sheep = data;
    }
}

fn give(h: &mut Harness, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name(item).unwrap();
    h.world.set_players(vec![facts]);
}

fn hooked(h: &mut Harness) -> Arc<RecordingHooks> {
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    hooks
}

fn interact(h: &mut Harness) -> InteractionResult {
    h.mob(|cx| crate::entity::mob::kinds::interact(cx, PLAYER, Hand::Main))
}

fn wool_items(h: &Harness) -> Vec<(String, Vec3)> {
    h.world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(item) => Some((item.stack().item().name().to_owned(), e.base.pos)),
            _ => None,
        })
        .collect()
}

fn sound(name: &str) -> u32 {
    crate::entity::mob::sounds::sound_id(name).unwrap()
}

/// The nine goals in insertion order, with the eat block goal at 5.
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
            (5, "EatBlockGoal"),
            (6, "WaterAvoidingRandomStrollGoal"),
            (7, "LookAtPlayerGoal"),
            (8, "RandomLookAroundGoal"),
        ]
    );
    assert!(matches!(&ai.goals.goals[5].goal, GoalKind::EatBlock(_)));
}

/// `Sheared` and `Color` (a byte) round-trip; an out-of-range colour reads as white.
#[test]
fn codec_round_trip() {
    let mut h = harness();
    set_sheep(
        &mut h,
        SheepData {
            color: 14,
            sheared: true,
        },
    );
    let entity = h.world.context_ref().entities.get(h.id).unwrap().clone();
    let mut stored = encode(&entity).unwrap();
    assert_eq!(stored.get("Color"), Some(&Tag::Byte(14)));
    assert_eq!(stored.boolean("Sheared"), Some(true));
    let Decoded::Record(loaded) = decode_with(&stored, &mut JavaRandom::new(0)) else {
        panic!("a sheep decodes into a record");
    };
    let expected = Species::Sheep(SheepData {
        color: 14,
        sheared: true,
    });
    assert!(matches!(&loaded.kind, EntityKind::Mob(m) if m.species == expected));
    stored.insert("Color", Tag::Byte(40));
    let Decoded::Record(loaded) = decode_with(&stored, &mut JavaRandom::new(0)) else {
        panic!("decodes");
    };
    assert!(
        matches!(&loaded.kind, EntityKind::Mob(m) if matches!(m.species,
        Species::Sheep(SheepData { color: 0, sheared: true })))
    );
}

/// The synched wool byte: the colour in the low bits, 16 when sheared, unset at 0.
#[test]
fn synched_wool() {
    let type_id = crate::entity::types::type_id("minecraft:sheep").unwrap();
    let slot = index(type_id, "DATA_WOOL_ID").unwrap();
    let mut data = crate::entity::data::SynchedData::default();
    super::sync_wool(type_id, SheepData::default(), &mut data);
    assert_eq!(data.get(slot), None);
    let red_sheared = SheepData {
        color: 14,
        sheared: true,
    };
    super::sync_wool(type_id, red_sheared, &mut data);
    assert_eq!(data.get(slot), Some(&DataValue::Byte(30)));
}

/// A level random that answers scripted `nextInt(bound)` values.
struct Script(Vec<i32>);

impl RandomSource for Script {
    fn next_long(&mut self) -> i64 {
        0
    }
    fn next_int(&mut self) -> i32 {
        0
    }
    fn next_int_bounded(&mut self, _bound: i32) -> i32 {
        self.0.remove(0)
    }
    fn next_float(&mut self) -> f32 {
        0.0
    }
    fn next_double(&mut self) -> f64 {
        0.0
    }
}

/// The spawn colour: `nextInt(100)` over the configuration's four rare colours and its common
/// one, whose `nextInt(500)` turns pink on 499. Dye ids: white 0, pink 6, gray 7, light gray 8,
/// brown 12, black 15.
#[test]
fn spawn_colour_draws() {
    let pick = |warm, cold, draws: &[i32]| {
        let mut script = Script(draws.to_vec());
        let color = random_color(warm, cold, &mut script);
        assert!(script.0.is_empty(), "every scripted draw is used");
        color
    };
    // Temperate: black 5, gray 5, light gray 5, brown 3, white 82.
    assert_eq!(pick(false, false, &[0]), 15);
    assert_eq!(pick(false, false, &[5]), 7);
    assert_eq!(pick(false, false, &[14]), 8);
    assert_eq!(pick(false, false, &[17]), 12);
    assert_eq!(pick(false, false, &[18, 0]), 0);
    assert_eq!(pick(false, false, &[99, 498]), 0);
    assert_eq!(pick(false, false, &[50, 499]), 6);
    // Warm: gray, light gray, white, black, brown common.
    assert_eq!(pick(true, false, &[0]), 7);
    assert_eq!(pick(true, false, &[10]), 0);
    assert_eq!(pick(true, false, &[15]), 15);
    assert_eq!(pick(true, false, &[18, 3]), 12);
    // Warm wins over cold; cold: light gray, gray, white, brown, black common.
    assert_eq!(pick(true, true, &[0]), 7);
    assert_eq!(pick(false, true, &[0]), 8);
    assert_eq!(pick(false, true, &[17]), 12);
    assert_eq!(pick(false, true, &[18, 499]), 6);
    assert_eq!(pick(false, true, &[18, 1]), 15);
}

/// A lamb's colour: the crafted mix of the parents' dyes without a draw, else either parent's
/// by one `L.nextBoolean()`.
#[test]
fn lamb_colour_mixing() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut l = LegacyRandom::new(5);
    let before = l.clone();
    assert_eq!(mixed_color(0, 15, &mut l), 7, "white and black make gray");
    assert_eq!(mixed_color(14, 4, &mut l), 1, "red and yellow make orange");
    assert_eq!(
        mixed_color(11, 0, &mut l),
        3,
        "blue and white make light blue"
    );
    assert_eq!(l, before, "a crafted mix draws nothing");
    let mut expected = before.clone();
    let first = expected.next(1) != 0;
    let color = mixed_color(15, 12, &mut l);
    assert_eq!(color, if first { 15 } else { 12 });
    assert_eq!(l, expected);
}

/// Shears on an adult sheep: the hook, the shear sound for everyone, 1 to 3 wool items of its
/// colour a block above it from the `shearing/sheep` sequence, then sheared (wool byte 16).
#[test]
fn shearing() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    set_sheep(
        &mut h,
        SheepData {
            color: 14,
            sheared: false,
        },
    );
    give(&mut h, "minecraft:shears");
    let mut sequences = h.world.context_ref().loot_sequences.clone();
    let count = sequences.get(SHEARING_SEQUENCE).next_int_bounded(3) + 1;
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(hooks.calls_of(HookId::ShearEntity).len(), 1);
    assert!(sheep(&mut h).sheared);
    let items = wool_items(&h);
    assert_eq!(items.len(), usize::try_from(count).unwrap());
    for (name, pos) in &items {
        assert_eq!(name, "minecraft:red_wool");
        assert_eq!(pos.y, 65.0);
    }
    let type_id = crate::entity::types::type_id("minecraft:sheep").unwrap();
    let slot = index(type_id, "DATA_WOOL_ID").unwrap();
    let data = &h.world.context_ref().entities.get(h.id).unwrap().base.data;
    assert_eq!(data.get(slot), Some(&DataValue::Byte(30)));
    let shear = sound("minecraft:entity.sheep.shear");
    let events = h.world.context_ref().events.entities.events().to_vec();
    assert!(events.iter().any(|e| matches!(e,
        EntityEvent::SoundEntity { sound, entity, except: None, .. }
            if *sound == shear && *entity == h.id)));

    // Already sheared, or a lamb: the action is consumed without effect.
    assert_eq!(interact(&mut h), InteractionResult::Consume);
    set_sheep(&mut h, SheepData::default());
    mob(&mut h).mob.ageable.as_mut().unwrap().age = -24000;
    assert_eq!(interact(&mut h), InteractionResult::Consume);
    assert_eq!(hooks.calls_of(HookId::ShearEntity).len(), 1);

    // A cancelled hook passes and leaves the wool on.
    mob(&mut h).mob.ageable.as_mut().unwrap().age = 0;
    hooks.answer(HookId::ShearEntity, Answer::Cancel);
    assert_eq!(interact(&mut h), InteractionResult::Pass);
    assert!(!sheep(&mut h).sheared);
}

/// A dye of another colour on an unsheared sheep: the dye sound for everyone but the player,
/// the hook, the colour; the same colour, a sheared sheep or a cancel pass.
#[test]
fn dyeing() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    give(&mut h, "minecraft:red_dye");
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(sheep(&mut h).color, 14);
    let dye = sound("minecraft:item.dye.use");
    let events = h.world.context_ref().events.entities.events().to_vec();
    assert!(events.iter().any(|e| matches!(e,
        EntityEvent::Sound { sound, except: Some(PLAYER), .. } if *sound == dye)));
    assert_eq!(interact(&mut h), InteractionResult::Pass, "already red");

    give(&mut h, "minecraft:blue_dye");
    hooks.answer(HookId::SheepDyeWool, Answer::Dye(4));
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(sheep(&mut h).color, 4, "the hook picked yellow");
    hooks.answer(HookId::SheepDyeWool, Answer::Cancel);
    assert_eq!(interact(&mut h), InteractionResult::Pass);
    assert_eq!(sheep(&mut h).color, 4);
    hooks.allow(HookId::SheepDyeWool);
    set_sheep(
        &mut h,
        SheepData {
            color: 4,
            sheared: true,
        },
    );
    assert_eq!(interact(&mut h), InteractionResult::Pass, "sheared");
}

/// 26.4 moved the dye into `Sheep.mobInteract`: the item tag decides, the same colour
/// answers CONSUME, a sheared sheep falls through to the breeding path, and the hook still
/// runs.
#[test]
fn mv_b2_dyeing_in_26_4_is_the_mob_interaction() {
    use plank_data::{GameVersion, game_data};

    game_data::with_version(GameVersion::V26_4, || {
        let mut h = harness();
        let hooks = hooked(&mut h);
        give(&mut h, "minecraft:red_dye");
        assert_eq!(
            interact(&mut h),
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(sheep(&mut h).color, 14);
        let dye = sound("minecraft:item.dye.use");
        let events = h.world.context_ref().events.entities.events().to_vec();
        assert!(events.iter().any(|e| matches!(e,
            EntityEvent::Sound { sound, except: Some(PLAYER), .. } if *sound == dye)));
        // Already red: 26.4 answers CONSUME where 26.3 answers PASS.
        assert_eq!(interact(&mut h), InteractionResult::Consume);

        give(&mut h, "minecraft:blue_dye");
        hooks.answer(HookId::SheepDyeWool, Answer::Dye(4));
        assert_eq!(
            interact(&mut h),
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(sheep(&mut h).color, 4, "the hook picked yellow");
        hooks.answer(HookId::SheepDyeWool, Answer::Cancel);
        assert_eq!(interact(&mut h), InteractionResult::Pass);
        assert_eq!(sheep(&mut h).color, 4);
        hooks.allow(HookId::SheepDyeWool);
        set_sheep(
            &mut h,
            SheepData {
                color: 4,
                sheared: true,
            },
        );
        assert_eq!(interact(&mut h), InteractionResult::Pass, "sheared");
        // An item outside the tag is not the sheep's business.
        give(&mut h, "minecraft:stick");
        assert_eq!(interact(&mut h), InteractionResult::Pass);
    });
}

/// `ate`: the wool grows back and a lamb grows 60 seconds; a cancelled hook skips both.
#[test]
fn eating_regrows_wool() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    set_sheep(
        &mut h,
        SheepData {
            color: 0,
            sheared: true,
        },
    );
    mob(&mut h).mob.ageable.as_mut().unwrap().age = -24000;
    hooks.answer(HookId::SheepRegrowWool, Answer::Cancel);
    h.mob(crate::entity::mob::kinds::ate);
    assert!(sheep(&mut h).sheared);
    assert_eq!(mob(&mut h).mob.ageable.unwrap().age, -24000);
    hooks.allow(HookId::SheepRegrowWool);
    h.mob(crate::entity::mob::kinds::ate);
    assert!(!sheep(&mut h).sheared);
    assert_eq!(mob(&mut h).mob.ageable.unwrap().age, -22800);
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

/// Runs the eat block goal from `start` until it ate.
fn graze(h: &mut Harness) {
    let mut goal = EatBlockGoal::default();
    h.run(|cx| {
        goal.start(cx);
        for _ in 0..20 {
            goal.tick(cx);
        }
    });
}

/// Grazing on a grass block: with `mob_griefing` it becomes dirt (level event 2001 with the
/// grass block's state); without it (the hook's event starts cancelled) it stays, unless the
/// hook allows it; the sheep eats either way.
#[test]
fn grazing_grass_block() {
    let below = BlockPos::new(0, 63, 0);
    let mut h = harness();
    let hooks = hooked(&mut h);
    h.world.put(below, state("minecraft:grass_block"));
    set_sheep(
        &mut h,
        SheepData {
            color: 0,
            sheared: true,
        },
    );
    graze(&mut h);
    assert_eq!(h.world.state(below), state("minecraft:dirt"));
    assert!(!sheep(&mut h).sheared);
    let calls = hooks.calls_of(HookId::EntityChangeBlock);
    assert_eq!(calls.len(), 1);
    let grass = i32::from(state("minecraft:grass_block"));
    assert!(
        h.world
            .context_ref()
            .events
            .events()
            .iter()
            .any(|e| matches!(e,
        WorldEvent::LevelEvent { event: 2001, pos, data, .. } if *pos == below && *data == grass))
    );

    h.world.put(below, state("minecraft:grass_block"));
    h.world.context().rules.mob_griefing = false;
    set_sheep(
        &mut h,
        SheepData {
            color: 0,
            sheared: true,
        },
    );
    graze(&mut h);
    assert_eq!(h.world.state(below), state("minecraft:grass_block"));
    assert!(!sheep(&mut h).sheared, "it ate anyway");

    hooks.answer(HookId::EntityChangeBlock, Answer::Bool(true));
    graze(&mut h);
    assert_eq!(
        h.world.state(below),
        state("minecraft:dirt"),
        "the hook allowed it"
    );
}

/// Grazing short grass at the feet destroys it (no drops); a grass block below stays.
#[test]
fn grazing_short_grass() {
    let feet = BlockPos::new(0, 64, 0);
    let below = BlockPos::new(0, 63, 0);
    let mut h = harness();
    h.world.put(below, state("minecraft:grass_block"));
    h.world.put(feet, state("minecraft:short_grass"));
    graze(&mut h);
    assert_eq!(h.world.state(feet), 0);
    assert_eq!(h.world.state(below), state("minecraft:grass_block"));
}

/// `canUse`: the `E.nextInt(500)` roll of an adult must be 0, then grass below.
#[test]
fn grazing_can_use() {
    let seed = (0..100_000_i64)
        .find(|seed| JavaRandom::new(*seed).next_int(500) == 0)
        .unwrap();
    let mut h = harness();
    let mut goal = EatBlockGoal::default();
    h.world
        .put(BlockPos::new(0, 63, 0), state("minecraft:grass_block"));
    h.world.context().entity_random = JavaRandom::new(seed);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.world
        .put(BlockPos::new(0, 63, 0), state("minecraft:stone"));
    h.world.context().entity_random = JavaRandom::new(seed);
    assert!(!h.run(|cx| goal.can_use(cx)));
    h.world
        .put(BlockPos::new(0, 63, 0), state("minecraft:grass_block"));
    h.world.context().entity_random = JavaRandom::new(seed + 1);
    if JavaRandom::new(seed + 1).next_int(500) != 0 {
        assert!(!h.run(|cx| goal.can_use(cx)));
    }
}

/// The death table drops the wool of the sheep's colour, none once sheared.
#[test]
fn death_loot_by_colour() {
    let mut h = harness();
    let roll = |h: &mut Harness| {
        let this =
            crate::enchant::location::facts_from_world(h.world.as_dyn(), EntityRef::Stored(h.id))
                .unwrap();
        let params = crate::loot::eval::EntityRoll {
            this: &this,
            attacker: None,
            direct_attacker: None,
            source: None,
            killed_by_player: false,
            attacking_player: None,
        };
        crate::loot::entity::roll(
            &mut h.world,
            "minecraft:entities/sheep",
            0,
            &params,
            BlockPos::new(0, 64, 0),
            0.0,
        )
        .iter()
        .map(|stack| stack.item().name())
        .collect::<Vec<_>>()
    };
    set_sheep(
        &mut h,
        SheepData {
            color: 14,
            sheared: false,
        },
    );
    let drops = roll(&mut h);
    assert!(drops.contains(&"minecraft:red_wool"), "{drops:?}");
    assert!(drops.contains(&"minecraft:mutton"), "{drops:?}");
    set_sheep(
        &mut h,
        SheepData {
            color: 14,
            sheared: true,
        },
    );
    let drops = roll(&mut h);
    assert!(
        !drops.iter().any(|name| name.ends_with("_wool")),
        "{drops:?}"
    );
}

/// The shearing drops' motion: each spawn draws its constructor values first, then two
/// floats for the sideways push, one up and two sideways again leave `E` in that order.
#[test]
fn shearing_drop_motion_follows_the_spawn_draws() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let wool = ItemStack::of(ItemId::from_name("minecraft:white_wool").unwrap(), 1);
    let mut h = harness();
    h.world.context().entity_random = JavaRandom::new(99);
    let mut reference = JavaRandom::new(99);
    let mut expected = Vec::new();
    for _ in 0..2 {
        crate::util::uuid::insecure_uuid(&mut reference);
        crate::entity::item::constructor_yaw(&mut reference);
        let base = crate::entity::item::default_motion(&mut reference);
        let push_x = f64::from((reference.next_float() - reference.next_float()) * 0.1);
        let push_y = f64::from(reference.next_float() * 0.05);
        let push_z = f64::from((reference.next_float() - reference.next_float()) * 0.1);
        expected.push(Vec3::new(
            base[0] + push_x,
            base[1] + push_y,
            base[2] + push_z,
        ));
    }
    h.mob(|cx| {
        super::spawn_shearing_drops(cx, vec![wool.clone(), wool]);
    });
    let motions: Vec<Vec3> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(_) => Some(entity.base.motion),
            _ => None,
        })
        .collect();
    assert_eq!(motions, expected);
    assert_eq!(
        h.world.context().entity_random.next_int_unbounded(),
        reference.next_int_unbounded()
    );
}

/// A cancelled drop spawn consumes only the spawn's own draws: no motion jitter follows.
#[test]
fn shearing_drops_without_a_spawn_draw_no_jitter() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let wool = ItemStack::of(ItemId::from_name("minecraft:white_wool").unwrap(), 1);
    let mut h = harness();
    let hooks = hooked(&mut h);
    hooks.answer(HookId::EntityDropItem, Answer::Cancel);
    h.world.context().entity_random = JavaRandom::new(99);
    let mut reference = JavaRandom::new(99);
    for _ in 0..2 {
        crate::util::uuid::insecure_uuid(&mut reference);
        crate::entity::item::constructor_yaw(&mut reference);
        crate::entity::item::default_motion(&mut reference);
    }
    h.mob(|cx| {
        super::spawn_shearing_drops(cx, vec![wool.clone(), wool]);
    });
    assert!(wool_items(&h).is_empty());
    assert_eq!(
        h.world.context().entity_random.next_int_unbounded(),
        reference.next_int_unbounded(),
        "only the two spawn attempts drew"
    );
}

/// Eating regrows the wool first, and only then ages a lamb by the same sixty seconds;
/// a cancelled regrow hook leaves the sheep untouched.
#[test]
fn eating_regrows_then_ages_only_a_lamb() {
    use crate::entity::mob::breeding::BABY_START_AGE;

    let mut h = harness();
    set_sheep(
        &mut h,
        SheepData {
            color: 0,
            sheared: true,
        },
    );
    mob(&mut h).mob.ageable.as_mut().unwrap().age = BABY_START_AGE;
    h.mob(super::ate);
    assert!(!sheep(&mut h).sheared);
    assert_eq!(
        mob(&mut h).mob.ageable.unwrap().age,
        BABY_START_AGE + 1200,
        "sixty seconds of growth, unforced"
    );

    // An adult only regrows.
    set_sheep(
        &mut h,
        SheepData {
            color: 0,
            sheared: true,
        },
    );
    mob(&mut h).mob.ageable.as_mut().unwrap().age = 0;
    h.mob(super::ate);
    assert!(!sheep(&mut h).sheared);
    assert_eq!(mob(&mut h).mob.ageable.unwrap().age, 0);

    let hooks = hooked(&mut h);
    hooks.answer(HookId::SheepRegrowWool, Answer::Cancel);
    set_sheep(
        &mut h,
        SheepData {
            color: 0,
            sheared: true,
        },
    );
    mob(&mut h).mob.ageable.as_mut().unwrap().age = BABY_START_AGE;
    h.mob(super::ate);
    assert!(sheep(&mut h).sheared, "a cancel changes nothing");
    assert_eq!(mob(&mut h).mob.ageable.unwrap().age, BABY_START_AGE);
}

/// `Mob.ate`: grazing is an `eat` event, with or without `mob_griefing`; a cancelled regrowth
/// posts nothing.
#[test]
fn grazing_posts_eat() {
    use crate::world::game_event::GameEvent;

    let mut h = harness();
    let hooks = hooked(&mut h);
    h.world.context().rules.mob_griefing = false;
    h.world
        .put(BlockPos::new(0, 63, 0), state("minecraft:grass_block"));
    h.world.listen(BlockPos::new(0, 64, 0), 16);
    h.world.take_game_events();
    hooks.answer(HookId::SheepRegrowWool, Answer::Cancel);
    graze(&mut h);
    assert!(h.world.take_game_events().is_empty());
    hooks.allow(HookId::SheepRegrowWool);
    graze(&mut h);
    let posts = h.world.take_game_events();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].event, GameEvent::EAT);
    assert_eq!(posts[0].origin, AT);
    assert_eq!(posts[0].context.source, Some(EntityRef::Stored(h.id)));
}
