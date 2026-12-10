//! LL's focused tests (`m11d_ll`): the llama codec, strength and variant, the finalize
//! draws, the chest and carpet, the offspring genetics and the trader despawn.

use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::caravan::{self, LlamaGoal};
use super::*;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::mob::species::Species;
use crate::entity::mob::{MobCtx, breeding};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::LegacyRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn llama_type() -> i32 {
    crate::entity::types::type_id("minecraft:llama").unwrap()
}

fn trader_type() -> i32 {
    crate::entity::types::type_id("minecraft:trader_llama").unwrap()
}

fn data_of(world: &dyn BlockWorld, id: i32) -> LlamaData {
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    llama_of(mob).unwrap().clone()
}

fn edit_data(world: &mut dyn BlockWorld, id: i32, f: impl FnOnce(&mut LlamaData)) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    f(llama_of_mut(mob).unwrap());
}

fn trader_of(world: &dyn BlockWorld, id: i32) -> super::super::trader_llama::TraderLlamaData {
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let Species::TraderLlama(data) = &mob.species else {
        panic!("not a trader llama")
    };
    data.clone()
}

fn edit_trader(
    world: &mut dyn BlockWorld,
    id: i32,
    f: impl FnOnce(&mut super::super::trader_llama::TraderLlamaData),
) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let Species::TraderLlama(data) = &mut mob.species else {
        panic!("not a trader llama")
    };
    f(data);
}

#[test]
fn m11d_ll_codec_round_trips_the_defaults() {
    let data = LlamaData::default();
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Variant"), Some(&Tag::Int(0)));
    assert_eq!(out.get("Strength"), Some(&Tag::Int(0)));
    assert_eq!(out.get("ChestedHorse"), Some(&Tag::Byte(0)));
    assert_eq!(out.get("Items"), None);
    let mut back = LlamaData::default();
    back.load(&out);
    assert_eq!(back.variant, 0);
    assert_eq!(back.strength, 1, "a read strength clamps to at least 1");
    assert!(!back.chested);
}

#[test]
fn m11d_ll_codec_reads_the_llama_keys() {
    let nbt = Compound::new()
        .with("Strength", 4)
        .with("Variant", 2)
        .with("ChestedHorse", true)
        .with("Temper", 12);
    let mut data = LlamaData::default();
    data.load(&nbt);
    assert_eq!(data.strength, 4);
    assert_eq!(data.variant, 2);
    assert!(data.chested);
    assert_eq!(data.horse.temper, 12);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Strength"), Some(&Tag::Int(4)));
    assert_eq!(out.get("Variant"), Some(&Tag::Int(2)));
    assert_eq!(out.get("ChestedHorse"), Some(&Tag::Byte(1)));
}

#[test]
fn m11d_ll_strength_and_variant_clamp() {
    let mut data = LlamaData::default();
    data.set_strength(0);
    assert_eq!(data.strength, 1);
    data.set_strength(9);
    assert_eq!(data.strength, 5);
    data.set_variant(-3);
    assert_eq!(data.variant, 0);
    data.set_variant(7);
    assert_eq!(data.variant, 3);
}

#[test]
fn m11d_ll_random_strength_follows_the_draw() {
    // nextFloat first (0.5: at most 3), then nextInt(3).
    let mut random = LegacyRandom::new(0);
    let mut data = LlamaData::default();
    data.set_random_strength(&mut random);
    assert!((1..=3).contains(&data.strength));
}

#[test]
fn m11d_ll_inventory_columns_follow_the_strength() {
    let mut data = LlamaData::default();
    data.set_strength(3);
    assert_eq!(data.inventory_columns(), 0, "no chest, no columns");
    data.chested = true;
    assert_eq!(data.inventory_columns(), 3);
    assert_eq!(data.inventory_size(), 9);
    data.set_strength(5);
    assert_eq!(data.inventory_size(), 15);
}

#[test]
fn m11d_ll_finalize_draws_strength_and_a_herd_variant() {
    let mut world = MemoryWorld::new();
    world.context().random = LegacyRandom::new(7);
    let mut entity = spawn::create(&mut world, llama_type(), AT);
    let mut group = SpawnGroupData::default();
    spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Natural, &mut group);
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    let Species::Llama(data) = &mob.species else {
        panic!()
    };
    assert!((1..=5).contains(&data.strength));
    assert!((0..4).contains(&data.variant));
    assert_eq!(group.horse.map(|horse| horse.variant), Some(data.variant));
    // The chested horse draws only the maximum health (two ints).
    assert!(
        mob.living
            .attributes
            .has_attribute(abstract_horse::names::MAX_HEALTH)
    );
    assert!(
        mob.living
            .attributes
            .base(abstract_horse::names::MAX_HEALTH)
            >= f64::from(15_u8)
    );
}

#[test]
fn m11d_ll_finalize_keeps_the_herd_variant() {
    let mut world = MemoryWorld::new();
    world.context().random = LegacyRandom::new(11);
    let mut group = SpawnGroupData {
        horse: Some(spawn::HorseGroup { variant: 2 }),
        ..SpawnGroupData::default()
    };
    let mut entity = spawn::create(&mut world, llama_type(), AT);
    spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Natural, &mut group);
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    let Species::Llama(data) = &mob.species else {
        panic!()
    };
    assert_eq!(data.variant, 2);
}

#[test]
fn m11d_ll_chest_equips_on_a_tamed_adult() {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:chest");
    world.add_player(facts);
    let id = world.add_mob("minecraft:llama", AT);
    edit_data(&mut world, id, |data| {
        data.horse.tame.tame = true;
        data.strength = 3;
    });
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let result = interact(&mut cx, PLAYER, Hand::Main);
    assert!(result.consumes_action());
    let data = data_of(&*cx.world, id);
    assert!(data.chested);
    assert_eq!(data.horse.inventory.slots().len(), 9);
}

#[test]
fn m11d_ll_carpet_equips_in_the_body_slot() {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:white_carpet");
    world.add_player(facts);
    let id = world.add_mob("minecraft:llama", AT);
    edit_data(&mut world, id, |data| data.horse.tame.tame = true);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let _ = interact(&mut cx, PLAYER, Hand::Main);
    assert_eq!(
        cx.mob().mob.equipment.get(EquipmentSlot::Body).item(),
        item("minecraft:white_carpet")
    );
}

#[test]
fn m11d_ll_offspring_mixes_the_parents() {
    let mut world = MemoryWorld::new();
    let mut ids = Vec::new();
    for (x, strength, variant) in [(72.5, 2, 0), (74.5, 4, 3)] {
        let id = world.add_mob("minecraft:llama", Vec3::new(x, 64.0, 72.5));
        edit_data(&mut world, id, |data| {
            data.strength = strength;
            data.variant = variant;
            data.horse.tame.tame = true;
        });
        if let crate::entity::EntityKind::Mob(mob) =
            &mut world.context().entities.get_mut(id).unwrap().kind
            && let Some(ageable) = &mut mob.mob.ageable
        {
            ageable.in_love = 600;
        }
        ids.push(id);
    }
    world.context().entity_random = crate::util::java_random::JavaRandom::new(3);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: ids[0],
    };
    let child = breeding::spawn_child(&mut cx, ids[1]).expect("a child");
    let data = data_of(&*cx.world, child);
    assert!((1..=5).contains(&data.strength));
    assert!(data.variant == 0 || data.variant == 3);
}

#[test]
fn m11d_ll_trader_despawns_on_its_delay() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:trader_llama", AT);
    edit_trader(&mut world, id, |data| data.despawn_delay = 1);
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    super::super::trader_llama::tick_despawn(&mut cx, None);
    assert_eq!(
        cx.base().removal,
        Some(crate::entity::RemovalReason::Discarded)
    );
}

#[test]
fn m11d_ll_trader_despawn_keeps_a_tamed_llama() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:trader_llama", AT);
    edit_trader(&mut world, id, |data| {
        data.despawn_delay = 1;
        data.llama.horse.tame.tame = true;
    });
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    super::super::trader_llama::tick_despawn(&mut cx, None);
    assert_eq!(cx.base().removal, None);
    assert_eq!(trader_of(&*cx.world, id).despawn_delay, 1);
}

#[test]
fn m11d_ll_caravan_leave_clears_both_links() {
    let mut world = MemoryWorld::new();
    let head = world.add_mob("minecraft:llama", AT);
    let tail = world.add_mob("minecraft:llama", Vec3::new(10.5, 64.0, 8.5));
    edit_data(&mut world, tail, |data| data.caravan_head = Some(head));
    edit_data(&mut world, head, |data| data.caravan_tail = Some(tail));
    caravan::leave(&mut world, tail);
    assert_eq!(data_of(&world, tail).caravan_head, None);
    assert_eq!(data_of(&world, head).caravan_tail, None);
}

#[test]
fn m11d_ll_caravan_goal_names_itself() {
    let goal = LlamaGoal::follow_caravan(2.1);
    assert_eq!(goal.java_name(), "LlamaFollowCaravanGoal");
    assert_eq!(goal.flags(), crate::entity::ai::goal::MOVE);
    assert!(!goal.requires_update_every_tick());
}

#[test]
fn m11d_ll_attribute_lines_match_the_type() {
    use crate::entity::mob::tests::a_line;
    for path in ["llama", "trader_llama"] {
        let line = a_line(path);
        assert!(
            line.starts_with(&format!("A {path} cat=creature")),
            "{line}"
        );
        assert!(line.contains("max_health="), "{line}");
    }
    assert_eq!(
        trader_type(),
        crate::entity::types::type_id("minecraft:trader_llama").unwrap()
    );
}
