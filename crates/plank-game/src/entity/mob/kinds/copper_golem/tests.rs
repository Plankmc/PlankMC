//! CG's copper golem tests: the constructor draws, the codec, the synched values, the
//! oxidation timer, waxing and scraping, the lightning scrape, the statue conversion, the
//! interactions, the sounds by oxidation and the `mobdata_d` lines.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::ItemId;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::Vec3;

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::events::EntityEvent;
use crate::entity::mob::spawn::SoundKind;
use crate::entity::mob::species::Species;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn harness() -> Harness {
    Harness::new("minecraft:copper_golem", Vec3::new(0.5, 64.0, 0.5))
}

fn mob_in(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn data_of(world: &mut MemoryWorld, id: i32) -> CopperGolemData {
    match &mob_in(world, id).species {
        Species::CopperGolem(data) => data.clone(),
        _ => panic!("not a copper golem"),
    }
}

fn edit_data(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut CopperGolemData)) {
    if let Species::CopperGolem(data) = &mut mob_in(world, id).species {
        f(data);
    }
}

fn give(world: &mut MemoryWorld, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name(item).unwrap();
    world.set_players(vec![facts]);
}

fn sound_events(world: &MemoryWorld, name: &str) -> usize {
    let id = sound_id(name).unwrap();
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter(|e| {
            matches!(
                e,
                EntityEvent::Sound { sound, .. } | EntityEvent::SoundEntity { sound, .. }
                    if *sound == id
            )
        })
        .count()
}

/// The codec: both keys round trip; a fresh record is unset and unaffected.
#[test]
fn m11d_cg_nbt_round_trips_the_vanilla_keys() {
    let nbt = plank_nbt::Compound::new()
        .with("next_weather_age", 1234_i64)
        .with("weather_state", "weathered");
    let mut data = CopperGolemData::default();
    data.load(&nbt);
    assert_eq!(data.next_weather_age, 1234);
    assert_eq!(data.weather_state, WeatherState::Weathered);
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    assert_eq!(out, nbt);
}

#[test]
fn m11d_cg_nbt_defaults() {
    let mut data = CopperGolemData::default();
    data.load(&plank_nbt::Compound::new());
    assert_eq!(data.next_weather_age, UNSET_WEATHERING_TICK);
    assert_eq!(data.weather_state, WeatherState::Unaffected);
    // An unknown weather name keeps unaffected.
    data.load(&plank_nbt::Compound::new().with("weather_state", "rusty"));
    assert_eq!(data.weather_state, WeatherState::Unaffected);
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    assert_eq!(out.long("next_weather_age"), Some(UNSET_WEATHERING_TICK));
    assert_eq!(out.string("weather_state"), Some("unaffected"));
}

/// The synched values: the stage's and the state's varint ids, the defaults unset.
#[test]
fn m11d_cg_syncs_its_metadata() {
    let h = harness();
    let type_id = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .type_id;
    let mut data = CopperGolemData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    for name in ["DATA_WEATHER_STATE", "COPPER_GOLEM_STATE"] {
        assert_eq!(
            synched.get(crate::entity::data::index(type_id, name).unwrap()),
            None,
            "{name}"
        );
    }
    data.weather_state = WeatherState::Oxidized;
    data.state = CopperGolemState::DroppingItem;
    sync_data(type_id, &data, &mut synched);
    assert_eq!(
        synched.get(crate::entity::data::index(type_id, "DATA_WEATHER_STATE").unwrap()),
        Some(&crate::entity::data::DataValue::Encoded(
            super::super::cow::varint(3)
        ))
    );
    assert_eq!(
        synched.get(crate::entity::data::index(type_id, "COPPER_GOLEM_STATE").unwrap()),
        Some(&crate::entity::data::DataValue::Encoded(
            super::super::cow::varint(3)
        ))
    );
}

/// The constructor: UUID, yaw, the two sensor delays (nearest living 20, hurt by 10), then
/// the half-open sixty to one hundred draw from `E` for the transport cooldown memory.
#[test]
fn m11d_cg_constructor_draws_in_order() {
    let mut world = MemoryWorld::new();
    world.context().entity_random = JavaRandom::new(31);
    let id = world.add_mob("minecraft:copper_golem", Vec3::new(0.5, 64.0, 0.5));
    let mut e = JavaRandom::new(31);
    let (_, _) = (e.next_long(), e.next_long());
    let _yaw = e.next_float();
    let delays: Vec<i64> = [20, 10]
        .iter()
        .map(|&rate| i64::from(e.next_int(rate)))
        .collect();
    let cooldown = e.next_int_origin_bound(60, 100);
    let mob = mob_in(&mut world, id);
    let brain = mob.ai.as_deref().unwrap().brain.as_deref().unwrap();
    let got: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
    assert_eq!(got, delays);
    assert_eq!(
        brain
            .memories
            .get(crate::entity::ai::brain::memory::MemoryId::TransportItemsCooldownTicks),
        Some(&crate::entity::ai::brain::memory::MemoryValue::Int(
            cooldown
        ))
    );
}

/// The brain starts in CORE and IDLE.
#[test]
fn m11d_cg_brain_spec_wiring() {
    use crate::entity::ai::brain::activity::Activity;
    let type_id = crate::entity::types::type_id("minecraft:copper_golem").unwrap();
    let spec = super::ai::brain_spec(type_id);
    assert_eq!(spec.sensors.len(), 2);
    assert_eq!(spec.activities[0].activity, Activity::Core);
    assert_eq!(spec.activities[0].behaviors.len(), 6);
    assert_eq!(spec.activities[1].activity, Activity::Idle);
    assert_eq!(spec.activities[1].behaviors.len(), 3);
    let brain = crate::entity::ai::brain::Brain::new(&spec, &mut JavaRandom::new(0));
    let active: Vec<Activity> = brain.active().collect();
    assert_eq!(active, [Activity::Core, Activity::Idle]);
}

/// A fresh golem's timer is -1: the next server tick draws the next aging time from `L`, and
/// once reached the stage advances and the timer grows by another draw.
#[test]
fn m11d_cg_weathering_draws_and_advances() {
    let mut h = harness();
    let id = h.id;
    h.world.set_game_time(100);
    h.world.context().random = LegacyRandom::new(7);
    h.mob(update_weathering);
    let mut lr = LegacyRandom::new(7);
    let first = i64::from(504_000 + lr.next_int_bounded(48_001));
    let data = data_of(&mut h.world, id);
    assert_eq!(data.next_weather_age, 100 + first);
    assert_eq!(data.weather_state, WeatherState::Unaffected);
    // At the timer the stage advances and the timer is extended by a new draw.
    h.world.set_game_time(data.next_weather_age);
    h.mob(update_weathering);
    let data = data_of(&mut h.world, id);
    assert_eq!(data.weather_state, WeatherState::Exposed);
    let second = i64::from(504_000 + lr.next_int_bounded(48_001));
    assert_eq!(data.next_weather_age, 100 + first + second);
}

/// A waxed golem (-2) never ages and draws nothing.
#[test]
fn m11d_cg_waxed_golem_does_not_age() {
    let mut h = harness();
    let id = h.id;
    edit_data(&mut h.world, id, |data| {
        data.next_weather_age = IGNORE_WEATHERING_TICK;
        data.weather_state = WeatherState::Exposed;
    });
    h.world.set_game_time(1_000_000);
    h.world.context().random = LegacyRandom::new(7);
    h.mob(update_weathering);
    let data = data_of(&mut h.world, id);
    assert_eq!(data.next_weather_age, IGNORE_WEATHERING_TICK);
    assert_eq!(data.weather_state, WeatherState::Exposed);
}

/// A fully oxidized golem turns into an oxidized statue when the air check and the level
/// random pass, with a pose from `E` and the facing from its yaw.
#[test]
fn m11d_cg_oxidized_golem_becomes_a_statue() {
    let mut h = harness();
    let id = h.id;
    edit_data(&mut h.world, id, |data| {
        data.next_weather_age = 0;
        data.weather_state = WeatherState::Oxidized;
    });
    // A seed whose first float passes the chance.
    let mut seed = 0_i64;
    loop {
        let mut probe = LegacyRandom::new(seed);
        if probe.next_float() <= TURN_TO_STATUE_CHANCE {
            break;
        }
        seed += 1;
    }
    h.world.context().random = LegacyRandom::new(seed);
    h.world.context().entity_random = JavaRandom::new(5);
    let pos = h
        .world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .block_pos();
    h.mob(update_weathering);
    assert!(
        h.world.context_ref().entities.get(id).is_none(),
        "the golem is discarded"
    );
    let state = h.world.state(pos);
    let name = plank_data::blocks::block_of_state(state).unwrap().name;
    assert_eq!(name, "minecraft:oxidized_copper_golem_statue");
    let pose = plank_data::blocks::property_of(state, "copper_golem_pose").unwrap();
    assert!(STATUE_POSES.contains(&pose));
    assert!(h.world.block_entity(pos).is_some());
}

/// The name crosses the statue both ways under `components`, where the game keeps it.
#[test]
fn a_statue_keeps_the_name_under_components() {
    let name = plank_nbt::Tag::String("Statue".into());
    let mut h = harness();
    let id = h.id;
    edit_data(&mut h.world, id, |data| {
        data.next_weather_age = 0;
        data.weather_state = WeatherState::Oxidized;
    });
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .custom_name = Some(name.clone());
    let mut seed = 0_i64;
    while LegacyRandom::new(seed).next_float() > TURN_TO_STATUE_CHANCE {
        seed += 1;
    }
    h.world.context().random = LegacyRandom::new(seed);
    h.world.context().entity_random = JavaRandom::new(5);
    let pos = h
        .world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .block_pos();
    h.mob(update_weathering);
    let entity = h.world.block_entity(pos).cloned().expect("the statue");
    assert_eq!(
        entity
            .nbt
            .compound("components")
            .and_then(|c| c.get("minecraft:custom_name")),
        Some(&name),
        "{:?}",
        entity.nbt
    );
    assert_eq!(entity.nbt.get("CustomName"), None);

    // And back: a statue as a named item or another server leaves it.
    let mut world = MemoryWorld::new();
    let pos = plank_types::BlockPos::new(2, 64, 2);
    let state = plank_data::blocks::default_state("minecraft:copper_golem_statue").unwrap();
    world.put(pos, state);
    let kind = plank_world::expected_block_entity(state).unwrap();
    let mut be = plank_world::BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap();
    be.nbt.insert(
        "components",
        plank_nbt::Tag::Compound(
            plank_nbt::Compound::new().with("minecraft:custom_name", name.clone()),
        ),
    );
    world.put_block_entity(pos, be);
    let mut axe = ItemStack::of(ItemId::from_name("minecraft:iron_axe").unwrap(), 1);
    statue_use(&mut world, &mut axe, pos).unwrap();
    let golem = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:copper_golem")
        })
        .expect("the golem is back");
    assert_eq!(golem.base.custom_name, Some(name));
}

/// An axe scrapes one stage off and resets the timer; a waxed golem is un-waxed instead; a
/// honeycomb waxes it.
#[test]
fn m11d_cg_axe_and_honeycomb() {
    let mut h = harness();
    let id = h.id;
    edit_data(&mut h.world, id, |data| {
        data.next_weather_age = 10;
        data.weather_state = WeatherState::Weathered;
    });
    give(&mut h.world, "minecraft:iron_axe");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Server)
    );
    let data = data_of(&mut h.world, id);
    assert_eq!(data.weather_state, WeatherState::Exposed);
    assert_eq!(data.next_weather_age, UNSET_WEATHERING_TICK);
    assert_eq!(sound_events(&h.world, "minecraft:item.axe.scrape"), 1);
    // Honeycomb waxes.
    give(&mut h.world, "minecraft:honeycomb");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(
        data_of(&mut h.world, id).next_weather_age,
        IGNORE_WEATHERING_TICK
    );
    // An axe on a waxed golem un-waxes it.
    give(&mut h.world, "minecraft:iron_axe");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(
        data_of(&mut h.world, id).next_weather_age,
        UNSET_WEATHERING_TICK
    );
    assert_eq!(sound_events(&h.world, "minecraft:item.axe.wax_off"), 1);
}

/// Shears take the antenna (a poppy in the saddle slot) off and drop it; an empty hand takes
/// the held item back.
#[test]
fn m11d_cg_shear_and_take_item() {
    let mut h = harness();
    let id = h.id;
    let poppy = ItemId::from_name("minecraft:poppy").unwrap();
    mob_in(&mut h.world, id)
        .mob
        .equipment
        .set(ANTENNA_SLOT, ItemStack::of(poppy, 1));
    assert!(h.mob(|cx| ready_for_shearing(cx.mob())));
    give(&mut h.world, "minecraft:shears");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert!(
        mob_in(&mut h.world, id)
            .mob
            .equipment
            .get(ANTENNA_SLOT)
            .is_empty()
    );
    assert_eq!(
        sound_events(&h.world, "minecraft:entity.copper_golem.shear"),
        1
    );
    let poppies = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(&e.kind, EntityKind::Item(i) if i.stack().item() == poppy))
        .count();
    assert_eq!(poppies, 1);
    // An empty hand with a held item throws it.
    let stick = ItemId::from_name("minecraft:stick").unwrap();
    mob_in(&mut h.world, id)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, ItemStack::of(stick, 2));
    give(&mut h.world, "minecraft:air");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::None)
    );
    assert!(main_hand(mob_in(&mut h.world, id)).is_empty());
}

/// The hurt, death and step sounds follow the oxidation stage.
#[test]
fn m11d_cg_sounds_by_oxidation() {
    let mut h = harness();
    let id = h.id;
    let expected = [
        (
            WeatherState::Unaffected,
            "minecraft:entity.copper_golem.hurt",
        ),
        (WeatherState::Exposed, "minecraft:entity.copper_golem.hurt"),
        (
            WeatherState::Weathered,
            "minecraft:entity.copper_golem_weathered.hurt",
        ),
        (
            WeatherState::Oxidized,
            "minecraft:entity.copper_golem_oxidized.hurt",
        ),
    ];
    for (state, sound) in expected {
        edit_data(&mut h.world, id, |data| data.weather_state = state);
        let mob = mob_in(&mut h.world, id);
        assert_eq!(sounds(mob).hurt, sound_id(sound), "{state:?}");
    }
    let mob = mob_in(&mut h.world, id);
    assert_eq!(sounds(mob).ambient, None);
    assert_eq!(
        crate::entity::mob::living::species_sound(mob, type_id(), SoundKind::Ambient),
        None,
        "the golem has no ambient sound of its own"
    );
}

fn type_id() -> i32 {
    crate::entity::types::type_id("minecraft:copper_golem").unwrap()
}

/// A lightning strike scrapes one stage off once per bolt.
#[test]
fn m11d_cg_lightning_scrapes_once_per_bolt() {
    let mut h = harness();
    let id = h.id;
    edit_data(&mut h.world, id, |data| {
        data.weather_state = WeatherState::Weathered;
        data.next_weather_age = 5;
    });
    h.world.context().entity_random = JavaRandom::new(3);
    let bolt = crate::entity::lightning::strike(
        &mut h.world,
        Vec3::new(10.5, 64.0, 10.5),
        true,
        None,
        crate::hooks::LightningCause::Command,
    )
    .unwrap();
    h.mob(|cx| {
        thunder_hit(cx, bolt);
    });
    let data = data_of(&mut h.world, id);
    assert_eq!(data.weather_state, WeatherState::Exposed);
    assert_eq!(data.next_weather_age, UNSET_WEATHERING_TICK);
    assert!(data.last_lightning_bolt.is_some());
    // The same bolt again does nothing.
    edit_data(&mut h.world, id, |data| {
        data.weather_state = WeatherState::Weathered;
    });
    h.mob(|cx| {
        thunder_hit(cx, bolt);
    });
    assert_eq!(
        data_of(&mut h.world, id).weather_state,
        WeatherState::Weathered
    );
}

/// A pumpkin over a copper block builds a copper golem of that stage at the pumpkin's cell,
/// and the copper block becomes the matching copper chest facing the pumpkin.
#[test]
fn m11d_cg_copper_pattern_builds_a_golem() {
    let block = |name: &str| plank_data::blocks::default_state(name).unwrap();
    let mut world = MemoryWorld::new();
    let head = plank_types::BlockPos::new(8, 66, 8);
    let pumpkin = plank_data::blocks::block("minecraft:carved_pumpkin")
        .unwrap()
        .state_with(&[("facing", "east")])
        .unwrap();
    world.put(head, pumpkin);
    world.put(
        plank_types::BlockPos::new(8, 65, 8),
        block("minecraft:exposed_copper"),
    );
    assert!(crate::blocks::golem_pattern::on_placed(
        &mut world,
        pumpkin,
        head,
        block("minecraft:air")
    ));
    let golems: Vec<_> = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| {
            crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:copper_golem")
        })
        .collect();
    assert_eq!(golems.len(), 1);
    assert_eq!(golems[0].base.pos, Vec3::new(8.5, 66.05, 8.5));
    let Species::CopperGolem(data) = mob_species(&world, golems[0].base.id) else {
        panic!("not a copper golem")
    };
    assert_eq!(data.weather_state, WeatherState::Exposed);
    let chest = world.state(plank_types::BlockPos::new(8, 65, 8));
    assert_eq!(
        plank_data::blocks::block_of_state(chest).unwrap().name,
        "minecraft:exposed_copper_chest"
    );
    assert_eq!(
        plank_data::blocks::property_of(chest, "facing"),
        Some("east")
    );
    // The pumpkin and the copper block were cleared.
    assert_eq!(
        plank_data::blocks::block_of_state(world.state(head))
            .unwrap()
            .name,
        "minecraft:air"
    );
}

fn mob_species(world: &MemoryWorld, id: i32) -> &Species {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => &mob.species,
        _ => panic!("not a mob"),
    }
}

/// The source is any copper chest, the destination only a plain or trapped chest.
#[test]
fn m11d_cg_transport_block_rules() {
    use crate::entity::ai::brain::behaviors::copper_golem::{is_destination, is_source};
    plank_mojang::testing::install_registries().expect("official server jar");
    let state = |name: &str| plank_data::blocks::default_state(name).unwrap();
    for name in [
        "minecraft:copper_chest",
        "minecraft:exposed_copper_chest",
        "minecraft:waxed_oxidized_copper_chest",
    ] {
        assert!(is_source(state(name)), "{name}");
    }
    assert!(!is_source(state("minecraft:chest")));
    for name in ["minecraft:chest", "minecraft:trapped_chest"] {
        assert!(is_destination(state(name)), "{name}");
    }
    assert!(!is_destination(state("minecraft:barrel")));
    assert!(!is_destination(state("minecraft:copper_chest")));
}

/// The pickup takes the first non-empty stack, at most 16; the place fills an empty slot or
/// merges into a same-item one.
#[test]
fn m11d_cg_transport_pickup_and_place() {
    use crate::container::block_entity::ContainerContents;
    use crate::entity::ai::brain::behaviors::copper_golem::{
        add_items_to_container, container_accepts, pickup_item_from_container,
    };
    use crate::menu::Storage;
    plank_mojang::testing::install_registries().expect("official server jar");
    let stone = ItemId::from_name("minecraft:stone").unwrap();
    let dirt = ItemId::from_name("minecraft:dirt").unwrap();
    let mut contents = ContainerContents::empty(27);
    contents.set(
        3,
        plank_items::ItemSlot::from_stack(ItemStack::of(stone, 20)),
    );
    contents.set(4, plank_items::ItemSlot::from_stack(ItemStack::of(dirt, 2)));
    let picked = pickup_item_from_container(&mut contents);
    assert_eq!(picked.item(), stone);
    assert_eq!(picked.count(), 16);
    assert_eq!(contents.get(3).stack().unwrap().count(), 4);
    // The golem places the stone back: the first empty slot (0) takes it, slot 3 keeps 4.
    let leftover = add_items_to_container(&mut contents, ItemStack::of(stone, 3));
    assert!(leftover.is_empty());
    assert_eq!(contents.get(0).stack().unwrap().count(), 3);
    assert_eq!(contents.get(3).stack().unwrap().count(), 4);
    // A different item with a full container stays.
    let mut full = ContainerContents::empty(2);
    full.set(
        0,
        plank_items::ItemSlot::from_stack(ItemStack::of(stone, 64)),
    );
    full.set(
        1,
        plank_items::ItemSlot::from_stack(ItemStack::of(stone, 64)),
    );
    let leftover = add_items_to_container(&mut full, ItemStack::of(dirt, 1));
    assert_eq!(leftover.item(), dirt);
    // The acceptance test: an empty container or one with the hand's item.
    assert!(container_accepts(
        &ContainerContents::empty(4),
        &ItemStack::of(dirt, 1)
    ));
    assert!(container_accepts(&contents, &ItemStack::of(stone, 1)));
    let mut stones = ContainerContents::empty(2);
    stones.set(
        0,
        plank_items::ItemSlot::from_stack(ItemStack::of(stone, 1)),
    );
    assert!(!container_accepts(&stones, &ItemStack::of(dirt, 1)));
}

/// A statue use with `stack` at `pos`.
fn statue_use(
    world: &mut MemoryWorld,
    stack: &mut ItemStack,
    pos: plank_types::BlockPos,
) -> Option<crate::interaction::use_on::UseOutcome> {
    use crate::blocks::golem_statue;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hit, Placer};
    use crate::interaction::use_on::UseContext;
    use crate::world::Direction;
    let placer = Placer {
        entity_id: PLAYER,
        uuid: 0xAB,
        mode: plank_types::GameMode::Survival,
        yaw: 180.0,
        pitch: 60.0,
        eyes: Vec3::new(2.5, 65.62, 4.5),
        feet: Vec3::new(2.5, 64.0, 4.5),
        secondary_use: false,
        op_level: 0,
    };
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: plank_types::BlockPos, _: u16| None;
    let mut context = UseContext {
        luck: 0.0,
        placer: &placer,
        signs: &mut signs,
        random: &mut random,
        containers: &mut hook,
        hotbar: None,
        fall_flying: false,
    };
    let hit = Hit {
        pos,
        face: Direction::Up,
        location: Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 0.5,
        ),
        inside: false,
    };
    let state = world.state(pos);
    golem_statue::use_item_on(world, &mut context, Hand::Main, stack, state, hit)
}

/// A non-axe item cycles a statue's pose.
#[test]
fn m11d_cg_statue_pose_cycles() {
    let mut world = MemoryWorld::new();
    let pos = plank_types::BlockPos::new(2, 64, 2);
    world.put(
        pos,
        plank_data::blocks::default_state("minecraft:copper_golem_statue").unwrap(),
    );
    let mut stick = ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), 1);
    let outcome = statue_use(&mut world, &mut stick, pos).unwrap();
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(
        plank_data::blocks::property_of(world.state(pos), "copper_golem_pose"),
        Some("sitting")
    );
}

/// An axe on the unaffected weathering statue gives the golem back (custom name and facing
/// kept); on another stage it passes to the scraping transformer.
#[test]
fn m11d_cg_statue_axe_gives_the_golem_back() {
    let mut world = MemoryWorld::new();
    let pos = plank_types::BlockPos::new(2, 64, 2);
    let exposed = plank_data::blocks::block("minecraft:exposed_copper_golem_statue")
        .unwrap()
        .state_with(&[("facing", "east")])
        .unwrap();
    world.put(pos, exposed);
    let mut axe = ItemStack::of(ItemId::from_name("minecraft:iron_axe").unwrap(), 1);
    assert_eq!(statue_use(&mut world, &mut axe, pos), None);
    let unaffected = plank_data::blocks::block("minecraft:copper_golem_statue")
        .unwrap()
        .state_with(&[("facing", "east")])
        .unwrap();
    world.put(pos, unaffected);
    let kind = plank_world::expected_block_entity(unaffected).unwrap();
    let mut be = plank_world::BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap();
    be.nbt
        .insert("CustomName", plank_nbt::Tag::String("Statue".into()));
    world.put_block_entity(pos, be);
    let outcome = statue_use(&mut world, &mut axe, pos).unwrap();
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(
        plank_data::blocks::block_of_state(world.state(pos))
            .unwrap()
            .name,
        "minecraft:air"
    );
    let golem = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:copper_golem")
        })
        .expect("the golem is back");
    assert_eq!(
        golem.base.custom_name,
        Some(plank_nbt::Tag::String("Statue".into()))
    );
    assert_eq!(golem.base.yaw, 270.0);
}

/// The transport behavior takes the first stack of a copper chest into the main hand over
/// one trip (target, walk, 60 interaction ticks, pickup).
#[test]
fn m11d_cg_transport_takes_from_a_copper_chest() {
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    use crate::entity::ai::brain::memory::{Memories, MemoryId};
    let mut h = harness();
    let chest_pos = BlockPos::new(1, 64, 0);
    let chest_state = plank_data::blocks::default_state("minecraft:copper_chest").unwrap();
    h.world.put(chest_pos, chest_state);
    let stone = ItemId::from_name("minecraft:stone").unwrap();
    let mut slots = vec![plank_items::ItemSlot::Empty; 27];
    slots[0] = plank_items::ItemSlot::from_stack(ItemStack::of(stone, 20));
    let mut chest = plank_world::BlockEntity::new_at(
        plank_world::expected_block_entity(chest_state).unwrap(),
        chest_pos.x,
        chest_pos.y,
        chest_pos.z,
    )
    .unwrap();
    chest.nbt.insert(
        "Items",
        crate::container::block_entity::items_tag(&slots, false)
            .unwrap()
            .unwrap(),
    );
    h.world.put_block_entity(chest_pos, chest);
    let mut memories = Memories::default();
    for memory in [
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::TransportItemsCooldownTicks,
        MemoryId::IsPanicking,
        MemoryId::VisitedBlockPositions,
        MemoryId::UnreachableTransportBlockPositions,
    ] {
        memories.register(memory);
    }
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| {
        for tick in 0..63 {
            behavior.tick(cx, &mut memories, i64::from(tick));
        }
    });
    let hand = main_hand(mob_in(&mut h.world, h.id));
    assert_eq!(hand.item(), stone);
    assert_eq!(hand.count(), 16);
}

/// `matchesLeavingItemsRequirement` is checked again at the transfer: a destination chest
/// holding only another item refuses the deposit, so the golem keeps its stack.
#[test]
fn m11d_cg_refuses_a_chest_with_another_item_at_the_transfer() {
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    use crate::entity::ai::brain::memory::{Memories, MemoryId};
    let mut h = harness();
    let chest_pos = BlockPos::new(1, 64, 0);
    let chest_state = plank_data::blocks::default_state("minecraft:chest").unwrap();
    h.world.put(chest_pos, chest_state);
    let iron = ItemId::from_name("minecraft:iron_ingot").unwrap();
    let mut slots = vec![plank_items::ItemSlot::Empty; 27];
    slots[0] = plank_items::ItemSlot::from_stack(plank_items::ItemStack::of(iron, 1));
    let mut chest = plank_world::BlockEntity::new_at(
        plank_world::expected_block_entity(chest_state).unwrap(),
        chest_pos.x,
        chest_pos.y,
        chest_pos.z,
    )
    .unwrap();
    chest.nbt.insert(
        "Items",
        crate::container::block_entity::items_tag(&slots, false)
            .unwrap()
            .unwrap(),
    );
    h.world.put_block_entity(chest_pos, chest);
    let cobble = plank_items::ItemStack::of(ItemId::from_name("minecraft:cobblestone").unwrap(), 5);
    h.run(|cx| {
        set_main_hand(cx.mob, cobble.clone());
    });
    let mut memories = Memories::default();
    for memory in [
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::TransportItemsCooldownTicks,
        MemoryId::IsPanicking,
        MemoryId::VisitedBlockPositions,
        MemoryId::UnreachableTransportBlockPositions,
    ] {
        memories.register(memory);
    }
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| {
        for tick in 0..63 {
            behavior.tick(cx, &mut memories, i64::from(tick));
        }
    });
    let hand = main_hand(mob_in(&mut h.world, h.id));
    assert_eq!(hand.item(), cobble.item());
    assert_eq!(
        hand.count(),
        5,
        "nothing was deposited in the other-item chest"
    );
}

/// The visited transport positions are a saved brain memory (with its expiry), so a reloaded
/// golem does not choose the same chest again.
#[test]
fn m11d_cg_visited_positions_survive_a_reload() {
    use crate::entity::ai::brain::Brain;
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
    use crate::entity::ai::brain::nbt;
    let mut h = harness();
    let chest_pos = BlockPos::new(1, 64, 0);
    let chest_state = plank_data::blocks::default_state("minecraft:copper_chest").unwrap();
    h.world.put(chest_pos, chest_state);
    let chest = plank_world::BlockEntity::new_at(
        plank_world::expected_block_entity(chest_state).unwrap(),
        chest_pos.x,
        chest_pos.y,
        chest_pos.z,
    )
    .unwrap();
    h.world.put_block_entity(chest_pos, chest);
    let register = |memories: &mut Memories| {
        for memory in [
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
            MemoryId::TransportItemsCooldownTicks,
            MemoryId::IsPanicking,
            MemoryId::VisitedBlockPositions,
            MemoryId::UnreachableTransportBlockPositions,
        ] {
            memories.register(memory);
        }
    };
    let mut memories = Memories::default();
    register(&mut memories);
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| behavior.tick(cx, &mut memories, 0));
    let visited = |memories: &Memories| {
        matches!(
            memories.get(MemoryId::VisitedBlockPositions),
            Some(MemoryValue::GlobalPositions(list)) if list.iter().any(|(_, p)| *p == chest_pos)
        )
    };
    assert!(visited(&memories), "the targeted chest is visited");
    // Save the brain and load it again.
    let mut brain = Brain::default();
    std::mem::swap(&mut brain.memories, &mut memories);
    let saved = nbt::encode(Some(&brain));
    let mut loaded = Brain::default();
    register(&mut loaded.memories);
    assert!(nbt::decode(&saved, &mut loaded));
    assert!(visited(&loaded.memories), "the set survived the reload");
    assert_eq!(
        loaded.memories.ttl(MemoryId::VisitedBlockPositions),
        Some(6000)
    );
    // The reloaded golem skips the chest and gives up with the cooldown.
    let mut memories = loaded.memories;
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| behavior.tick(cx, &mut memories, 0));
    assert!(memories.has(MemoryId::TransportItemsCooldownTicks));
}

/// The copper golem's `R` placement lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
fn m11d_cg_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::util::java_random::JavaRandom;

    const SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("ds_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            if !options["types"]
                .split(',')
                .any(|name| name == "copper_golem")
            {
                continue;
            }
            for seed in options["seeds"].split(',') {
                let seed: i64 = seed.parse().unwrap();
                let key = format!("R {} {idx} copper_golem {seed}", f.name);
                let Some(hash) = expected.get(key.as_str()) else {
                    continue;
                };
                let pos = plank_types::BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                let type_id = type_id();
                let entity = crate::entity::mob::spawn::create(
                    &mut world,
                    type_id,
                    Vec3::new(
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y),
                        f64::from(pos.z) + 0.5,
                    ),
                );
                world.context().random = LegacyRandom::new(seed);
                world.context().entity_random = JavaRandom::new(seed + 1000);
                let placement = placement_for(type_id);
                let position = check_position(&world, type_id, placement, pos);
                let mut l = std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                let type_rule = check_type_rule(
                    &world,
                    type_id,
                    crate::hooks::SpawnReason::Natural,
                    pos,
                    &mut l,
                );
                let mob_rule =
                    check_mob_rule(&world, &entity, crate::hooks::SpawnReason::Natural, &mut l);
                world.context().random = l;
                let obstruction = check_obstruction(&world, &entity);
                let line = format!(
                    "R {} {idx} copper_golem {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                    f.name,
                    cell.0,
                    cell.1,
                    cell.2,
                    placement_name(placement),
                    heightmap_name(heightmap_for(type_id, placement)),
                    world.context().random.next_long(),
                    world.context().entity_random.next_long()
                );
                checked += 1;
                if crate::entity::mob::tests::digest(&line) != *hash {
                    failures.push(line);
                }
            }
        }
    }
    assert_eq!(checked, 6, "the copper golem R lines of the ds_ fixtures");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The oracle level of a `ds_` fixture: the fixture built, its biome everywhere, sea level
/// -63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = plank_types::BlockPos::new(x, 0, z);
            if world.state(pos) == 0 {
                world.put(pos, 0);
            }
        }
    }
    world.fill_biome(id);
    world.set_sea_level(-63);
    world.light_all();
    let context = world.context();
    context.environment.difficulty = 2;
    context.environment.day_time = 18_000;
    context.environment.sky_darken = 11;
    world
}

fn placement_name(placement: crate::entity::mob::placement::Placement) -> &'static str {
    use crate::entity::mob::placement::Placement;
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

fn heightmap_name(kind: plank_world::HeightmapKind) -> &'static str {
    match kind {
        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
        _ => "MOTION_BLOCKING_NO_LEAVES",
    }
}

/// The `A`, `N` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_cg_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1).copied() != Some("copper_golem") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => navigation_line(path),
            ["S", path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    "S",
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    crate::hooks::SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and 18 S lines of the copper golem");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The `N` oracle line of mob type `path` (the navigation's properties).
fn navigation_line(path: &str) -> String {
    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    use std::fmt::Write as _;
    let id = type_id();
    let entity =
        crate::entity::mob::spawn::create(&mut MemoryWorld::new(), id, Vec3::new(64.5, 64.0, 64.5));
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let nav = &mob.ai.as_ref().unwrap().navigation;
    let mut line = format!(
        "N {path} nav={} eval={} doors={}/{} float={} malus:",
        nav.kind.java_name(),
        nav.evaluator_name(),
        nav.can_open_doors(),
        nav.can_pass_doors(),
        nav.can_float(),
    );
    for path_type in PathType::ALL {
        let value = nav.maluses().get(path_type);
        if value.to_bits() != path_type.default_malus().to_bits() {
            let _ = write!(line, " {}={:x}", path_type.java_name(), value.to_bits());
        }
    }
    line
}

/// The antenna leaving the golem posts `unequip`, then the player's `shear`; a cancelled
/// shear posts neither.
#[test]
fn shearing_the_antenna_posts_unequip_then_shear() {
    use crate::world::game_event::GameEvent;

    for cancelled in [false, true] {
        let mut h = harness();
        let id = h.id;
        let poppy = ItemId::from_name("minecraft:poppy").unwrap();
        let record = h.world.context().entities.get_mut(id).unwrap();
        record.base.tick_count = 1;
        mob_in(&mut h.world, id)
            .mob
            .equipment
            .set(ANTENNA_SLOT, ItemStack::of(poppy, 1));
        if cancelled {
            let hooks = std::sync::Arc::new(crate::hooks::recording::RecordingHooks::new());
            hooks.answer(
                crate::hooks::HookId::ShearEntity,
                crate::hooks::recording::Answer::Cancel,
            );
            h.world.context().hooks = hooks;
        }
        give(&mut h.world, "minecraft:shears");
        h.world.listen(plank_types::BlockPos::new(0, 64, 0), 16);
        let result = h.mob(|cx| interact(cx, PLAYER, Hand::Main));
        let posts: Vec<_> = h
            .world
            .take_game_events()
            .into_iter()
            .map(|post| (post.event, post.context.source))
            .collect();
        if cancelled {
            assert_eq!(result, InteractionResult::Pass);
            assert_eq!(posts, []);
        } else {
            assert_eq!(
                posts,
                [
                    (GameEvent::UNEQUIP, Some(EntityRef::Stored(id))),
                    (GameEvent::SHEAR, Some(EntityRef::Player(PLAYER))),
                ]
            );
        }
    }
}

/// A golem near a chest another golem has open stops and waits, then walks on once it is
/// closed (`shouldQueueForTarget`).
#[test]
fn a_golem_queues_for_a_chest_somebody_has_open() {
    use crate::entity::ai::brain::behaviors::copper_golem::{
        TransportItemState, TransportItemsBetweenContainers,
    };
    use crate::entity::ai::brain::memory::{Memories, MemoryId};
    let mut h = harness();
    let chest_pos = BlockPos::new(2, 64, 0);
    let chest_state = plank_data::blocks::default_state("minecraft:copper_chest").unwrap();
    h.world.put(chest_pos, chest_state);
    let chest = plank_world::BlockEntity::new_at(
        plank_world::expected_block_entity(chest_state).unwrap(),
        chest_pos.x,
        chest_pos.y,
        chest_pos.z,
    )
    .unwrap();
    h.world.put_block_entity(chest_pos, chest);
    let other = h
        .world
        .add_mob("minecraft:copper_golem", Vec3::new(3.5, 64.0, 0.5));
    edit_data(&mut h.world, other, |data| {
        data.opened_chest_pos = Some(chest_pos);
    });
    let mut memories = Memories::default();
    for memory in [
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::TransportItemsCooldownTicks,
        MemoryId::IsPanicking,
        MemoryId::VisitedBlockPositions,
        MemoryId::UnreachableTransportBlockPositions,
    ] {
        memories.register(memory);
    }
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    // The first tick chooses the chest, the second one comes within 3 of it.
    h.run(|cx| {
        behavior.tick(cx, &mut memories, 0);
        behavior.tick(cx, &mut memories, 1);
    });
    assert_eq!(behavior.state, TransportItemState::Queuing);
    h.run(|cx| behavior.tick(cx, &mut memories, 2));
    assert_eq!(behavior.state, TransportItemState::Queuing);
    edit_data(&mut h.world, other, |data| data.opened_chest_pos = None);
    h.run(|cx| behavior.tick(cx, &mut memories, 3));
    assert_eq!(behavior.state, TransportItemState::Travelling);
    assert!(memories.has(MemoryId::WalkTarget));
}

/// The sorting behavior lets paths end below the surface, so the walk to a chest ends beside
/// it and not on top of it.
#[test]
fn a_sorting_golem_paths_beside_a_chest_not_onto_it() {
    use crate::entity::ai::Navigator;
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    use crate::entity::ai::brain::memory::Memories;
    use crate::entity::ai::navigation::PathNavigation;
    let mut h = harness();
    let id = h.id;
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .on_ground = true;
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=8 {
        for z in -3..=3 {
            h.world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let chest = BlockPos::new(5, 64, 0);
    let chest_state = plank_data::blocks::default_state("minecraft:chest").unwrap();
    h.world.put(chest, chest_state);
    let mut real = PathNavigation::for_type(type_id(), 16.0);
    let end = |h: &mut crate::entity::ai::test_support::Harness, real: &mut PathNavigation| {
        h.run(|cx| {
            let path = real.create_path_to_pos(cx.mob, chest, 0);
            path.and_then(|path| path.end_node().map(|node| (node.y, node.x)))
        })
    };
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    let mut memories = Memories::default();
    // Without the flag the golem would step up onto the chest.
    assert_eq!(end(&mut h, &mut real).map(|(y, _)| y), Some(65));
    h.run(|cx| {
        let mut cx = crate::entity::ai::AiCx {
            mob: &mut *cx.mob,
            nav: &mut real,
            moves: &mut *cx.moves,
            look: &mut *cx.look,
            jump: &mut *cx.jump,
            sensing: &mut *cx.sensing,
        };
        behavior.start(&mut cx, &mut memories, 0);
    });
    assert_eq!(end(&mut h, &mut real).map(|(y, _)| y), Some(64));
}

/// A walled-in chest: the path ends where no side of it can be reached and seen, so the
/// golem gives it up (`hasValidTravellingPath`).
#[test]
fn a_walled_in_chest_is_marked_unreachable() {
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    use crate::entity::ai::brain::memory::{Memories, MemoryId};
    use crate::entity::ai::navigation::PathNavigation;
    let mut h = harness();
    let id = h.id;
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .on_ground = true;
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=8 {
        for z in -3..=3 {
            h.world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let chest = BlockPos::new(5, 64, 0);
    let chest_state = plank_data::blocks::default_state("minecraft:copper_chest").unwrap();
    h.world.put(chest, chest_state);
    let entity = plank_world::BlockEntity::new_at(
        plank_world::expected_block_entity(chest_state).unwrap(),
        chest.x,
        chest.y,
        chest.z,
    )
    .unwrap();
    h.world.put_block_entity(chest, entity);
    for x in 3..=7 {
        for z in -2..=2 {
            for y in 64..=66 {
                // Open only right above the chest, so that it is not blocked.
                if BlockPos::new(x, y, z) != chest && BlockPos::new(x, y - 1, z) != chest {
                    h.world.put(BlockPos::new(x, y, z), stone);
                }
            }
        }
    }
    let mut memories = Memories::default();
    for memory in [
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::TransportItemsCooldownTicks,
        MemoryId::IsPanicking,
        MemoryId::VisitedBlockPositions,
        MemoryId::UnreachableTransportBlockPositions,
    ] {
        memories.register(memory);
    }
    let mut real = PathNavigation::for_type(type_id(), 16.0);
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| {
        let mut cx = crate::entity::ai::AiCx {
            mob: &mut *cx.mob,
            nav: &mut real,
            moves: &mut *cx.moves,
            look: &mut *cx.look,
            jump: &mut *cx.jump,
            sensing: &mut *cx.sensing,
        };
        behavior.start(&mut cx, &mut memories, 0);
        behavior.tick(&mut cx, &mut memories, 0);
        assert_eq!(behavior.target.map(|target| target.pos), Some(chest));
        behavior.tick(&mut cx, &mut memories, 1);
    });
    // Given up and, with no other chest, resting: the cooldown also clears both position
    // memories.
    assert_eq!(behavior.target, None);
    assert!(memories.has(MemoryId::TransportItemsCooldownTicks));
}

/// The sorting behavior never times out (`timedOut` is false): a trip and its 60 ticks at
/// the chest outlast the default duration of a behavior.
#[test]
fn the_sorting_behavior_outlasts_the_default_duration() {
    use crate::entity::ai::brain::behavior::BehaviorStatus;
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    use crate::entity::ai::brain::memory::{Memories, MemoryId};
    let mut h = harness();
    let mut memories = Memories::default();
    for memory in [
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::TransportItemsCooldownTicks,
        MemoryId::IsPanicking,
        MemoryId::VisitedBlockPositions,
        MemoryId::UnreachableTransportBlockPositions,
    ] {
        memories.register(memory);
    }
    let mut node = TransportItemsBetweenContainers::node();
    assert!(h.run(|cx| node.try_start(cx, &mut memories, 0)));
    memories.erase(MemoryId::TransportItemsCooldownTicks);
    h.run(|cx| node.tick_or_stop(cx, &mut memories, 1000));
    // With no chest the tick rests the golem; only that stops the behavior, not the time.
    assert!(memories.has(MemoryId::TransportItemsCooldownTicks));
    assert_eq!(node.status(), BehaviorStatus::Running);
}

/// The memories the sorting behavior asks for.
fn sorting_memories() -> crate::entity::ai::brain::memory::Memories {
    use crate::entity::ai::brain::memory::{Memories, MemoryId};
    let mut memories = Memories::default();
    for memory in [
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::TransportItemsCooldownTicks,
        MemoryId::IsPanicking,
        MemoryId::VisitedBlockPositions,
        MemoryId::UnreachableTransportBlockPositions,
    ] {
        memories.register(memory);
    }
    memories
}

/// The halves of the double chest beside the golem: it faces north, so the right half, the
/// container's first, is the farther one.
const LEFT: BlockPos = BlockPos::new(1, 64, 0);
const RIGHT: BlockPos = BlockPos::new(2, 64, 0);

fn put_chest(
    world: &mut MemoryWorld,
    pos: BlockPos,
    name: &str,
    half: &str,
    slots: &[plank_items::ItemSlot],
) {
    let state =
        plank_data::blocks::block_of_state(plank_data::blocks::default_state(name).unwrap())
            .unwrap()
            .state_with(&[
                ("facing", "north"),
                ("type", half),
                ("waterlogged", "false"),
            ])
            .unwrap();
    world.put(pos, state);
    let mut chest = plank_world::BlockEntity::new_at(
        plank_world::expected_block_entity(state).unwrap(),
        pos.x,
        pos.y,
        pos.z,
    )
    .unwrap();
    if let Some(items) = crate::container::block_entity::items_tag(slots, false).unwrap() {
        chest.nbt.insert("Items", items);
    }
    world.put_block_entity(pos, chest);
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

/// 27 slots, `filled` from the first one on.
fn slots(filled: &[ItemStack]) -> Vec<plank_items::ItemSlot> {
    let mut slots = vec![plank_items::ItemSlot::Empty; 27];
    for (slot, stack) in slots.iter_mut().zip(filled) {
        *slot = plank_items::ItemSlot::from_stack(stack.clone());
    }
    slots
}

/// The items of `name` in the chest half at `pos`.
fn count_in(world: &mut MemoryWorld, pos: BlockPos, name: &str) -> i32 {
    let item = ItemId::from_name(name).unwrap();
    crate::block_entity::with_live(world, pos, |_world, live| {
        let storage = live.storage().unwrap();
        (0..27)
            .filter_map(|slot| crate::menu::Storage::get(&storage, slot).stack().cloned())
            .filter(|stack| stack.item() == item)
            .map(|stack| stack.count())
            .sum()
    })
    .unwrap()
}

/// A harness with the double chest `name` holding `left` and `right`, and the golem `hand`.
fn double_chest(name: &str, left: &[ItemStack], right: &[ItemStack], hand: &ItemStack) -> Harness {
    let mut h = harness();
    put_chest(&mut h.world, LEFT, name, "left", &slots(left));
    put_chest(&mut h.world, RIGHT, name, "right", &slots(right));
    if !hand.is_empty() {
        h.run(|cx| {
            set_main_hand(cx.mob, hand.clone());
        });
    }
    h
}

/// One whole visit: choose, arrive, 60 ticks at the chest.
fn visit(h: &mut Harness) {
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    let mut memories = sorting_memories();
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| {
        for tick in 0..61 {
            behavior.tick(cx, &mut memories, i64::from(tick));
        }
    });
}

/// `CompoundContainer`: a double chest is read and written as one, the right half first.
#[test]
fn a_double_chest_is_one_container() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let iron = "minecraft:iron_ingot";
    let cobble = "minecraft:cobblestone";
    // Picking up: the chosen half is empty, the items are in the other one.
    let mut h = double_chest(
        "minecraft:copper_chest",
        &[],
        &[stack(iron, 20)],
        &ItemStack::EMPTY,
    );
    visit(&mut h);
    assert_eq!(main_hand(mob_in(&mut h.world, h.id)).count(), 16);
    assert_eq!(count_in(&mut h.world, RIGHT, iron), 4);

    // An empty chosen half beside another item: refused.
    let mut h = double_chest("minecraft:chest", &[], &[stack(cobble, 3)], &stack(iron, 5));
    visit(&mut h);
    assert_eq!(main_hand(mob_in(&mut h.world, h.id)).count(), 5);
    assert_eq!(count_in(&mut h.world, LEFT, iron), 0);
    assert_eq!(count_in(&mut h.world, RIGHT, iron), 0);

    // The same item only in the other half: put down there, the first slots of the chest.
    let mut h = double_chest(
        "minecraft:chest",
        &[stack(cobble, 3)],
        &[stack(iron, 1)],
        &stack(iron, 5),
    );
    visit(&mut h);
    assert!(main_hand(mob_in(&mut h.world, h.id)).is_empty());
    assert_eq!(count_in(&mut h.world, RIGHT, iron), 6);
    assert_eq!(count_in(&mut h.world, LEFT, iron), 0);

    // A first half that is nearly full: the rest goes into the second one.
    let mut full = vec![stack(iron, 64); 26];
    full.push(stack(iron, 60));
    let mut h = double_chest("minecraft:chest", &[], &full, &stack(iron, 16));
    visit(&mut h);
    let hand = main_hand(mob_in(&mut h.world, h.id)).count();
    assert_eq!(count_in(&mut h.world, RIGHT, iron), 27 * 64);
    assert_eq!(
        count_in(&mut h.world, LEFT, iron) + count_in(&mut h.world, RIGHT, iron) + hand,
        26 * 64 + 60 + 16
    );
    assert_eq!(count_in(&mut h.world, LEFT, iron), 12);
}

/// Queueing: two golems waiting for one chest do not open it together; the second one sees
/// the first one's open in the same tick.
#[test]
fn only_one_of_two_waiting_golems_opens_the_chest() {
    use crate::entity::ai::brain::behaviors::copper_golem::{
        TransportItemState, TransportItemsBetweenContainers,
    };
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut h = harness();
    let chest = BlockPos::new(1, 64, 0);
    put_chest(
        &mut h.world,
        chest,
        "minecraft:copper_chest",
        "single",
        &slots(&[]),
    );
    let holder = h
        .world
        .add_mob("minecraft:copper_golem", Vec3::new(2.5, 64.0, 0.5));
    edit_data(&mut h.world, holder, |data| {
        data.opened_chest_pos = Some(chest);
    });
    let other = h
        .world
        .add_mob("minecraft:copper_golem", Vec3::new(1.5, 64.0, 1.5));
    let first = h.id;
    let mut golems = [first, other].map(|id| {
        (
            id,
            sorting_memories(),
            TransportItemsBetweenContainers::copper_golem(),
        )
    });
    let mut tick = |h: &mut Harness, time: i64| {
        for (id, memories, behavior) in &mut golems {
            h.id = *id;
            h.run(|cx| behavior.tick(cx, memories, time));
        }
        golems.each_ref().map(|(_, _, behavior)| behavior.state)
    };
    tick(&mut h, 0);
    assert_eq!(tick(&mut h, 1), [TransportItemState::Queuing; 2]);
    edit_data(&mut h.world, holder, |data| data.opened_chest_pos = None);
    // Both resume and arrive in this tick; only the first starts.
    assert_eq!(
        tick(&mut h, 2),
        [TransportItemState::Interacting, TransportItemState::Queuing]
    );
    assert_eq!(
        data_of(&mut h.world, first).opened_chest_pos,
        Some(chest),
        "opened in the tick it arrived"
    );
}

/// A target whose block entity was replaced is dropped, and the golem that then finds
/// nothing is idle in that same tick.
#[test]
fn a_replaced_target_is_dropped() {
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    use crate::entity::ai::brain::memory::MemoryId;
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut h = harness();
    let chest = BlockPos::new(1, 64, 0);
    let put = |world: &mut MemoryWorld| {
        put_chest(
            world,
            chest,
            "minecraft:copper_chest",
            "single",
            &slots(&[]),
        );
    };
    put(&mut h.world);
    let mut memories = sorting_memories();
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| {
        behavior.tick(cx, &mut memories, 0);
        behavior.tick(cx, &mut memories, 1);
        behavior.tick(cx, &mut memories, 2);
    });
    assert!(data_of(&mut h.world, h.id).opened_chest_pos.is_some());
    h.world.take_block_entity(chest);
    put(&mut h.world);
    h.run(|cx| behavior.tick(cx, &mut memories, 3));
    assert_eq!(behavior.target, None);
    assert!(memories.has(MemoryId::TransportItemsCooldownTicks));
    let golem = data_of(&mut h.world, h.id);
    assert_eq!(golem.opened_chest_pos, None);
    assert_eq!(golem.state, CopperGolemState::Idle);
}

/// The other half blocked while the golem is at the chest: 26.4 combines the chest again and
/// finds no container, 26.3 keeps the one it chose.
#[test]
fn a_half_blocked_during_the_visit() {
    use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
    plank_mojang::testing::install_registries().expect("official server jar");
    let iron = "minecraft:iron_ingot";
    let mut h = double_chest(
        "minecraft:copper_chest",
        &[stack(iron, 8)],
        &[],
        &ItemStack::EMPTY,
    );
    let mut memories = sorting_memories();
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| {
        for tick in 0..3 {
            behavior.tick(cx, &mut memories, i64::from(tick));
        }
    });
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world
        .put(BlockPos::new(RIGHT.x, RIGHT.y + 1, RIGHT.z), stone);
    h.run(|cx| {
        for tick in 3..61 {
            behavior.tick(cx, &mut memories, i64::from(tick));
        }
    });
    let kept = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    let hand = main_hand(mob_in(&mut h.world, h.id)).count();
    assert_eq!(hand, if kept { 8 } else { 0 });
}

/// A golem pushed away from the chest it is working at goes back to travelling.
#[test]
fn a_golem_moved_away_from_its_chest_travels_again() {
    use crate::entity::ai::brain::behaviors::copper_golem::{
        TransportItemState, TransportItemsBetweenContainers,
    };
    use crate::entity::ai::brain::memory::{Memories, MemoryId};
    let mut h = harness();
    let chest_pos = BlockPos::new(1, 64, 0);
    let chest_state = plank_data::blocks::default_state("minecraft:copper_chest").unwrap();
    h.world.put(chest_pos, chest_state);
    let chest = plank_world::BlockEntity::new_at(
        plank_world::expected_block_entity(chest_state).unwrap(),
        chest_pos.x,
        chest_pos.y,
        chest_pos.z,
    )
    .unwrap();
    h.world.put_block_entity(chest_pos, chest);
    let mut memories = Memories::default();
    for memory in [
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::TransportItemsCooldownTicks,
        MemoryId::IsPanicking,
        MemoryId::VisitedBlockPositions,
        MemoryId::UnreachableTransportBlockPositions,
    ] {
        memories.register(memory);
    }
    let mut behavior = TransportItemsBetweenContainers::copper_golem();
    h.run(|cx| {
        for tick in 0..5 {
            behavior.tick(cx, &mut memories, tick);
        }
    });
    assert_eq!(behavior.state, TransportItemState::Interacting);
    assert!(behavior.ticks_since_reaching_target > 0);
    let id = h.id;
    h.world.context().entities.get_mut(id).unwrap().base.pos = Vec3::new(9.5, 64.0, 0.5);
    h.run(|cx| behavior.tick(cx, &mut memories, 5));
    assert_eq!(behavior.state, TransportItemState::Travelling);
    assert_eq!(behavior.ticks_since_reaching_target, 0);
    assert_eq!(behavior.interaction_state, None);
}

/// A golem that ages late (it was not ticked at its time) counts the next stage from the time
/// that was due, not from now.
#[test]
fn late_aging_counts_from_the_time_that_was_due() {
    let mut h = harness();
    let id = h.id;
    edit_data(&mut h.world, id, |data| {
        data.next_weather_age = 1_000;
        data.weather_state = WeatherState::Unaffected;
    });
    h.world.set_game_time(1_037);
    h.world.context().random = LegacyRandom::new(7);
    h.mob(update_weathering);
    let draw = i64::from(504_000 + LegacyRandom::new(7).next_int_bounded(48_001));
    let data = data_of(&mut h.world, id);
    assert_eq!(data.weather_state, WeatherState::Exposed);
    assert_eq!(data.next_weather_age, 1_000 + draw);
}

/// The statue check does not wait for the aging time: an oxidized golem whose time is still
/// ahead turns all the same.
#[test]
fn oxidized_golem_turns_before_its_aging_time() {
    let mut h = harness();
    let id = h.id;
    edit_data(&mut h.world, id, |data| {
        data.next_weather_age = 1_000_000;
        data.weather_state = WeatherState::Oxidized;
    });
    let seed = (0..100_000)
        .find(|&seed| LegacyRandom::new(seed).next_float() <= TURN_TO_STATUE_CHANCE)
        .unwrap();
    h.world.context().random = LegacyRandom::new(seed);
    h.mob(update_weathering);
    assert!(h.world.context_ref().entities.get(id).is_none());
}

/// Reaching the last stage draws no further aging time and checks no statue in the same tick.
#[test]
fn reaching_the_last_stage_draws_nothing() {
    let mut h = harness();
    let id = h.id;
    edit_data(&mut h.world, id, |data| {
        data.next_weather_age = 10;
        data.weather_state = WeatherState::Weathered;
    });
    h.world.set_game_time(10);
    h.world.context().random = LegacyRandom::new(7);
    h.mob(update_weathering);
    assert_eq!(h.world.context().random, LegacyRandom::new(7));
    let data = data_of(&mut h.world, id);
    assert_eq!(data.weather_state, WeatherState::Oxidized);
    assert_eq!(data.next_weather_age, 0);
}

#[test]
fn a_golem_from_a_named_statue_shows_the_name_at_once() {
    let mut world = MemoryWorld::new();
    let pos = plank_types::BlockPos::new(2, 64, 2);
    let statue = plank_data::blocks::default_state("minecraft:copper_golem_statue").unwrap();
    world.put(pos, statue);
    let kind = plank_world::expected_block_entity(statue).unwrap();
    let mut be = plank_world::BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap();
    be.nbt
        .insert("CustomName", plank_nbt::Tag::String("Statue".into()));
    world.put_block_entity(pos, be);
    let mut axe = ItemStack::of(ItemId::from_name("minecraft:iron_axe").unwrap(), 1);
    statue_use(&mut world, &mut axe, pos).unwrap();
    let golem = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:copper_golem")
        })
        .expect("the golem is back");
    let slot = crate::entity::data::index(golem.base.type_id, "DATA_CUSTOM_NAME").unwrap();
    assert!(golem.base.data.get(slot).is_some());
}
