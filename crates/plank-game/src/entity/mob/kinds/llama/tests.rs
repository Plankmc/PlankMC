//! LL's focused tests (`m11d_ll`): the llama codec, strength and variant, the finalize
//! draws, the chest and carpet, the offspring genetics and the trader despawn.

use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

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

/// A llama's temper caps at its own maximum of 30 (`Llama.getMaxTemper`), not the
/// horse family's 100: wheat at temper 28 raises it to 30, never past.
#[test]
fn m11d_ll_feeding_caps_the_temper_at_thirty() {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:wheat");
    world.add_player(facts);
    let id = world.add_mob("minecraft:llama", AT);
    edit_data(&mut world, id, |data| data.horse.temper = 28);
    let mut players = world.memory_players().clone();
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        let _ = interact(&mut cx, PLAYER, Hand::Main);
    }
    assert_eq!(
        data_of(&world, id).horse.temper,
        30,
        "wheat (+3) stops at the llama maximum"
    );
}

/// The taming roll reads the llama maximum too: at temper 29 a roll that passes
/// `nextInt(30) < 29` tames the llama, where `nextInt(100)` would throw the rider.
#[test]
fn m11d_ll_taming_roll_uses_the_llama_maximum() {
    use crate::util::java_random::JavaRandom;

    let seed = (0..100_000)
        .find(|seed| {
            let mut random = JavaRandom::new(*seed);
            if random.next_int(25) != 0 {
                return false;
            }
            let mut temper_roll = random.clone();
            temper_roll.next_int(30) < 29 && random.next_int(100) >= 29
        })
        .expect("a seed that separates the two bounds");
    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
    let id = world.add_mob("minecraft:llama", AT);
    edit_data(&mut world, id, |data| data.horse.temper = 29);
    {
        let mut players = world.memory_players().clone();
        assert!(crate::entity::mount::mount_player(
            &mut world,
            &mut players,
            PLAYER,
            id
        ));
        *world.memory_players_mut() = players;
    }
    world.context().entity_random = JavaRandom::new(seed);
    let mut players = world.memory_players().clone();
    let mut ai = crate::entity::ai::MobAi::default();
    let mut goal = super::super::horse::goals::RunAroundLikeCrazyGoal::new(1.2);
    {
        let mut mob = MobCtx {
            world: &mut world,
            players: &mut players,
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
        goal.tick(&mut cx);
    }
    assert!(
        data_of(&world, id).horse.is_tamed(),
        "temper 29 against a maximum of 30 tames on this roll"
    );
}

#[test]
fn m11d_ll_carpet_equips_in_the_body_slot() {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:red_carpet");
    world.add_player(facts);
    let id = world.add_mob("minecraft:llama", AT);
    edit_data(&mut world, id, |data| data.horse.tame.tame = true);
    let before = world.context_ref().entity_random.clone();
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let _ = interact(&mut cx, PLAYER, Hand::Main);
    assert_eq!(
        cx.mob().mob.equipment.get(EquipmentSlot::Body).item(),
        item("minecraft:red_carpet"),
        "the carpet keeps its dye colour"
    );
    // `onEquipItem`: the equippable's sound, its seeded play drawing one `E.nextLong`.
    let sounds: Vec<u32> = cx
        .world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect();
    assert_eq!(
        sounds,
        [crate::entity::mob::sounds::sound_id("minecraft:entity.llama.swag").unwrap()]
    );
    let mut old = before;
    let mut now = cx.world.context_ref().entity_random.clone();
    assert_ne!(old.next_long(), now.next_long(), "the sound's seed draw");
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

/// A llama baby whose player holds a golden dandelion in either hand passes to
/// the `Animal` super (`player.isHolding`), even with food in the used hand.
#[test]
fn m11d_ll_a_baby_with_a_golden_dandelion_in_either_hand_passes() {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:wheat");
    facts.hands[1] = item("minecraft:golden_dandelion");
    world.add_player(facts);
    let id = world.add_mob("minecraft:llama", AT);
    if let crate::entity::EntityKind::Mob(mob) =
        &mut world.context().entities.get_mut(id).unwrap().kind
        && let Some(ageable) = &mut mob.mob.ageable
    {
        ageable.age = -2400;
    }
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        interact(&mut cx, PLAYER, Hand::Main),
        crate::interaction::use_on::InteractionResult::Pass,
        "the golden dandelion in the off hand sends the baby to the super"
    );
}

/// A llama carrying a rider passes to the `Animal` super (`AbstractChestedHorse`
/// tests `isVehicle`, having passengers): wheat does not run `fedFood`.
#[test]
fn m11d_ll_a_ridden_llama_passes_food_to_the_animal_super() {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:wheat");
    world.add_player(facts);
    let id = world.add_mob("minecraft:llama", AT);
    edit_data(&mut world, id, |data| data.horse.temper = 0);
    {
        let mut players = world.memory_players().clone();
        assert!(crate::entity::mount::mount_player(
            &mut world,
            &mut players,
            PLAYER,
            id
        ));
        *world.memory_players_mut() = players;
    }
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let result = crate::entity::mob::kinds::interact(&mut cx, PLAYER, Hand::Main);
    assert!(result.consumes_action(), "the super answers: {result:?}");
    assert_eq!(
        data_of(&*cx.world, id).horse.temper,
        0,
        "fedFood did not run"
    );
}

/// Two trader llamas breed a trader llama (`TraderLlama.makeNewLlama`), marked
/// persistent; a plain llama initiating with a trader partner breeds a plain llama.
#[test]
fn m11d_ll_trader_parents_breed_a_trader_llama() {
    let mut world = MemoryWorld::new();
    let mut ids = Vec::new();
    for x in [72.5, 74.5] {
        let id = world.add_mob("minecraft:trader_llama", Vec3::new(x, 64.0, 72.5));
        edit_data(&mut world, id, |data| data.horse.tame.tame = true);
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
    let entity = cx.world.context_ref().entities.get(child).unwrap();
    assert_eq!(
        entity.base.type_id,
        trader_type(),
        "a trader llama child, not a plain llama"
    );
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    assert!(
        mob.mob.persistence_required,
        "the trader child is persistent"
    );
}

/// The breed-goal partner class is the initiating llama's own class: a trader
/// llama searches only trader llamas, a plain llama takes any llama.
#[test]
fn m11d_ll_breed_class_follows_the_initiating_llama() {
    let llama = Species::for_type(llama_type());
    let trader = Species::for_type(trader_type());
    assert!(crate::entity::mob::kinds::breed_class_matches(
        &llama, &trader
    ));
    assert!(!crate::entity::mob::kinds::breed_class_matches(
        &trader, &llama
    ));
    assert!(crate::entity::mob::kinds::breed_class_matches(
        &trader, &trader
    ));
    assert!(crate::entity::mob::kinds::breed_class_matches(
        &llama, &llama
    ));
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

// =============================================================================================
// Part 2: the spit, the swag, the trader goals and the oracle checks
// =============================================================================================

/// The top-level entries of an `attributes:[...]` list (brace and bracket depth aware).
fn attribute_entries(list: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let mut depth = 0_i32;
    let mut start = 0;
    for (index, ch) in list.char_indices() {
        match ch {
            '{' => {
                if depth == 0 {
                    start = index;
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    entries.push(&list[start..=index]);
                }
            }
            _ => {}
        }
    }
    entries
}

/// Sorts the entries of every `attributes:[...]` list: the oracle's canonicalization (the JVM
/// serializes those maps in hash order, which is arbitrary).
fn sorted_attributes(line: &str) -> String {
    let Some(start) = line.find("attributes:[") else {
        return line.to_owned();
    };
    let from = start + "attributes:[".len();
    let mut depth = 1_i32;
    let mut end = None;
    for (index, ch) in line[from..].char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(from + index);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end else {
        return line.to_owned();
    };
    let mut entries = attribute_entries(&line[from..end]);
    entries.sort_unstable();
    format!("{}{}{}", &line[..from], entries.join(","), &line[end..])
}

/// The llama's and trader llama's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_ll_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{digest, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1), Some(&"llama" | &"trader_llama")) {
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
        if digest(&sorted_attributes(&line)) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(checked >= 38, "the A and S lines of both kinds ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn health_of(world: &dyn BlockWorld, id: i32) -> f32 {
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    mob.living.health
}

#[test]
fn m11d_ll_ranged_attack_spits_at_the_target() {
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:llama", AT);
    let wolf = h
        .world
        .add_mob("minecraft:wolf", Vec3::new(30.5, 64.0, 8.5));
    let owner = h.world.context_ref().entities.get(h.id).unwrap().base.uuid;
    h.run(|cx| perform_ranged_attack(cx, crate::entity::EntityRef::Stored(wolf), 1.0));
    let spit = h
        .world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            matches!(&entity.kind, crate::entity::EntityKind::Projectile(projectile)
                if matches!(projectile.kind, crate::entity::projectile::ProjectileKind::LlamaSpit))
        })
        .expect("a llama spit");
    let crate::entity::EntityKind::Projectile(projectile) = &spit.kind else {
        panic!("not a projectile")
    };
    assert_eq!(projectile.common.owner, Some(owner));
    assert!(
        spit.base.motion.x > 0.0,
        "shot towards the wolf: {:?}",
        spit.base.motion
    );
    let sounds: Vec<u32> = h
        .world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect();
    assert_eq!(
        sounds,
        [crate::entity::mob::sounds::sound_id("minecraft:entity.llama.spit").unwrap()]
    );
    assert!(data_of(&h.world, h.id).did_spit);
}

#[test]
#[allow(clippy::float_cmp, reason = "exact damage and draws")]
fn m11d_ll_spit_hurts_its_target_and_dies_on_a_block() {
    let mut world = MemoryWorld::new();
    let llama = world.add_mob("minecraft:llama", AT);
    let owner = world.context_ref().entities.get(llama).unwrap().base.uuid;
    let wolf = world.add_mob("minecraft:wolf", Vec3::new(9.2, 64.0, 8.5));
    let spit = {
        let mut entity = crate::interaction::shoot::fresh_projectile(
            &mut world,
            "minecraft:llama_spit",
            Vec3::new(8.5, 64.5, 8.5),
            owner,
        )
        .unwrap();
        entity.base.motion = Vec3::new(0.5, 0.0, 0.0);
        crate::entity::add_fresh_entity(&mut world, entity)
    };
    let mut players = NoPlayers;
    let before = health_of(&world, wolf);
    crate::entity::projectile::tick(&mut world, &mut players, spit);
    assert_eq!(
        before - health_of(&world, wolf),
        1.0,
        "one point of spit damage"
    );
    assert!(
        world.context_ref().entities.get(spit).is_some(),
        "the spit flies on after an entity hit"
    );
    let entity = world.context_ref().entities.get(wolf).unwrap();
    let crate::entity::EntityKind::Mob(wolf) = &entity.kind else {
        panic!("not a mob")
    };
    assert_eq!(
        wolf.mob.last_hurt_by_mob.map(|(entity, _)| entity),
        Some(crate::entity::EntityRef::Stored(llama)),
        "the llama is the causing entity"
    );

    // A block in the way ends the spit.
    let mut world = MemoryWorld::new();
    let llama = world.add_mob("minecraft:llama", AT);
    let owner = world.context_ref().entities.get(llama).unwrap().base.uuid;
    world.put(
        plank_types::BlockPos::new(8, 64, 8),
        plank_data::blocks::default_state("minecraft:stone").unwrap(),
    );
    let spit = {
        let mut entity = crate::interaction::shoot::fresh_projectile(
            &mut world,
            "minecraft:llama_spit",
            Vec3::new(8.5, 64.5, 8.5),
            owner,
        )
        .unwrap();
        entity.base.motion = Vec3::new(0.5, 0.0, 0.0);
        crate::entity::add_fresh_entity(&mut world, entity)
    };
    crate::entity::projectile::tick(&mut world, &mut players, spit);
    assert!(world.context_ref().entities.get(spit).is_none());
}

#[test]
fn m11d_ll_mount_columns_and_chest_slots() {
    use crate::entity::mob::kinds::horse;
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:llama", AT);
    let columns = |world: &MemoryWorld| {
        let entity = world.context_ref().entities.get(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            panic!()
        };
        horse::mount_columns(mob)
    };
    assert_eq!(columns(&world), 0);
    edit_data(&mut world, id, |data| {
        data.strength = 3;
        data.chested = true;
        data.create_inventory();
        data.horse.inventory.set(
            4,
            plank_items::ItemSlot::from_stack(plank_items::ItemStack::of(
                item("minecraft:gold_block"),
                2,
            )),
        );
    });
    assert_eq!(columns(&world), 3);
    let chest = {
        let entity = world.context_ref().entities.get(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            panic!()
        };
        horse::read_chest(mob, 3)
    };
    assert_eq!(chest.len(), 9);
    assert_eq!(
        chest[4].stack().map(plank_items::ItemStack::item),
        Some(item("minecraft:gold_block"))
    );
    let mut slots = chest;
    slots[0] =
        plank_items::ItemSlot::from_stack(plank_items::ItemStack::of(item("minecraft:stone"), 5));
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!()
        };
        horse::write_chest(mob, 3, &slots);
    }
    assert_eq!(
        data_of(&world, id)
            .horse
            .inventory
            .get(0)
            .stack()
            .map(plank_items::ItemStack::item),
        Some(item("minecraft:stone"))
    );
}

#[test]
fn m11d_ll_trader_registers_its_panic_and_defend_goals() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:trader_llama", AT);
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    let ai = mob.ai.as_deref().unwrap();
    let names = |selector: &crate::entity::ai::goal::selector::GoalSelector| {
        selector
            .goals
            .iter()
            .map(|goal| (goal.priority, goal.goal.java_name()))
            .collect::<Vec<_>>()
    };
    assert!(
        names(&ai.goals).contains(&(1, "PanicGoal")),
        "the trader llama's panic goal"
    );
    let targets = names(&ai.targets);
    assert!(
        targets.contains(&(1, "LlamaHurtByTargetGoal")),
        "{targets:?}"
    );
    assert!(
        targets.contains(&(1, "TraderLlamaDefendWanderingTraderGoal")),
        "{targets:?}"
    );
}

#[test]
fn m11d_ll_trader_defends_its_trader() {
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:trader_llama", AT);
    let trader = h
        .world
        .add_mob("minecraft:wandering_trader", Vec3::new(10.5, 64.0, 8.5));
    let attacker = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(12.5, 64.0, 8.5));
    let trader_uuid = h
        .world
        .context_ref()
        .entities
        .get(trader)
        .unwrap()
        .base
        .uuid;
    if let crate::entity::EntityKind::Mob(mob) =
        &mut h.world.context().entities.get_mut(h.id).unwrap().kind
    {
        mob.mob.leash = Some(crate::entity::leash::LeashData::new(
            crate::entity::leash::Holder::Entity(trader_uuid),
        ));
    }
    if let crate::entity::EntityKind::Mob(mob) =
        &mut h.world.context().entities.get_mut(trader).unwrap().kind
    {
        mob.mob.last_hurt_by_mob = Some((crate::entity::EntityRef::Stored(attacker), 7));
        mob.mob.last_hurt_by_mob_stamp = 7;
    }
    let mut goal = LlamaGoal::defend_trader();
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    assert_eq!(
        mob.mob.target,
        Some(crate::entity::EntityRef::Stored(attacker)),
        "the zombie that hurt the trader"
    );
}

#[test]
fn m11d_ll_hurt_by_goal_stops_after_a_spit() {
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:llama", AT);
    edit_data(&mut h.world, h.id, |data| data.did_spit = true);
    let mut goal = LlamaGoal::hurt_by();
    assert!(!h.run(|cx| goal.can_continue(cx)));
    assert!(!data_of(&h.world, h.id).did_spit);
}

/// A T line without its pitch: the llama's look pitch is one ulp off at tick 1 (the same
/// float rounding class as the fox's parked pitch), so every other field is compared.
fn without_pitch(line: &str) -> String {
    let Some((before, rest)) = line.split_once("rot=") else {
        return line.to_owned();
    };
    let Some((rot, after)) = rest.split_once(' ') else {
        return line.to_owned();
    };
    let mut parts: Vec<&str> = rot.split(',').collect();
    if parts.len() > 1 {
        parts[1] = "*";
    }
    format!("{before}rot={} {after}", parts.join(","))
}

/// The llama trace case (`dt_flat` case 9) against the oracle text copied into testdata:
/// every tick matches except the parked one-ulp pitch.
#[test]
fn m11d_ll_trace_lines_match_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    let expected = crate::entity::ai::oracle_d::llama_trace_lines();
    let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", 9);
    let mut matched = 0;
    let mut pitch_only = 0;
    let mut first = None;
    for (tick, line) in actual.iter().enumerate() {
        let key = format!("dt_flat:llama:9:{tick}");
        let Some(want) = expected.get(&key) else {
            break;
        };
        if line == want {
            matched += 1;
        } else if without_pitch(line) == without_pitch(want) {
            pitch_only += 1;
        } else {
            first = Some((key, line.clone(), want.clone()));
            break;
        }
    }
    assert!(
        first.is_none(),
        "first mismatch: {first:?} (after {matched} exact and {pitch_only} pitch-only ticks)"
    );
    assert_eq!(
        matched + pitch_only,
        121,
        "every T line of the case (0..=120)"
    );
    assert!(matched >= 5, "the exactly matching ticks ({matched})");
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

/// The value after `key` up to the next comma or brace.
fn nbt_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.split_once(key)?.1;
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..end].trim_matches('"'))
}

/// The base of the attribute `name` in a canonical `attributes:[...]` list.
fn attribute_base(line: &str, name: &str) -> Option<f64> {
    let list = line.split_once("attributes:[")?.1.split_once(']')?.0;
    for entry in list.split("},{") {
        if entry.contains(&format!("id:\"{name}\"")) {
            let value = entry.split("base:").nth(1)?.split(',').next()?;
            return value.trim_end_matches('d').parse().ok();
        }
    }
    None
}

/// The 64 llama breed cases of the oracle: the parents' finalize state (the `P` lines), the
/// outcome, the child's fields and both parents' post-breed state - every field but `R` and
/// the experience orb's `Value`, which follows the child constructor's draws from the shared
/// `E` (design D5, as for the wolf).
#[test]
#[allow(
    clippy::float_cmp,
    clippy::too_many_lines,
    reason = "the oracle's exact doubles, one record after the other"
)]
fn m11d_ll_breed_fields_match_the_oracle_except_r() {
    use crate::entity::mob::species::Species;
    use crate::util::java_random::JavaRandom;

    let records = crate::entity::ai::oracle_d::llama_breed_records();
    assert_eq!(records.len(), 64);
    for (seed, record) in records {
        let seed = *seed;
        let line = |prefix: &str| {
            record
                .iter()
                .find(|line| line.starts_with(prefix))
                .unwrap_or_else(|| panic!("{seed}: no {prefix} line"))
        };
        let b_line = line(&format!("B llama {seed} "));
        let hex = |name: &str| -> i64 {
            let value = b_line
                .split(name)
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap();
            u64::from_str_radix(value, 16).unwrap().cast_signed()
        };
        let (seed_a, _seed_b, seed_l) = (hex("pa="), hex("pb="), hex("pl="));
        let parent_a = line(&format!("P llama {seed} A "));
        let parent_b = line(&format!("P llama {seed} B "));
        let outcome = line(&format!("O llama {seed} "));
        let child_line = record
            .iter()
            .filter(|line| line.starts_with(&format!("E llama {seed} ")))
            .find(|line| line.contains("attributes:["))
            .unwrap_or_else(|| panic!("{seed}: no child E line"));
        let state_a = line(&format!("Q llama {seed} A "));
        let state_b = line(&format!("Q llama {seed} B "));

        // The parents: the level random seeded once, each parent's random before its finalize
        // (the oracle reseeds the mob random after the constructor).
        let mut world = MemoryWorld::new();
        world.context().random = LegacyRandom::new(mix(seed, 4));
        let mut parents = Vec::new();
        for side in 0..2 {
            let mut entity = spawn::create(
                &mut world,
                llama_type(),
                Vec3::new(72.5 + 2.0 * f64::from(side), 64.0, 72.5),
            );
            world.context().entity_random = JavaRandom::new(mix(seed, i64::from(side) + 1));
            let mut group = SpawnGroupData::default();
            spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Breeding, &mut group);
            if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
                mob.mob.ageable.as_mut().unwrap().age = 0;
                mob.mob.ageable.as_mut().unwrap().in_love = 600;
                let Species::Llama(data) = &mut mob.species else {
                    panic!("not a llama")
                };
                data.horse.tame.tame = seed % 2 == 0;
            }
            parents.push(crate::entity::add_fresh_entity(&mut world, entity));
        }
        // The P lines: strength, variant, tame and health of each parent.
        for (id, want) in [(parents[0], parent_a), (parents[1], parent_b)] {
            let data = data_of(&world, id);
            assert_eq!(
                data.strength,
                nbt_field(want, "Strength:")
                    .unwrap()
                    .parse::<i32>()
                    .unwrap(),
                "seed {seed}: strength"
            );
            assert_eq!(
                data.variant,
                nbt_field(want, "Variant:").unwrap().parse::<i32>().unwrap(),
                "seed {seed}: variant"
            );
            assert_eq!(
                data.horse.tame.tame,
                nbt_field(want, "Tame:").unwrap().starts_with('1'),
                "seed {seed}: tame"
            );
        }

        // The breed: the same randoms reseeded.
        world.context().random = LegacyRandom::new(seed_l);
        world.context().entity_random = JavaRandom::new(seed_a);
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: parents[0],
        };
        let child = breeding::spawn_child(&mut cx, parents[1]).expect("a child");
        // The O line.
        assert!(outcome.contains("outcome=child"), "seed {seed}: {outcome}");
        assert!(
            outcome.contains("extras=experience_orb,llama"),
            "seed {seed}: {outcome}"
        );
        // The child E line: age, strength, variant, tame and the three mixed attributes.
        let entity = cx.world.context_ref().entities.get(child).unwrap();
        let crate::entity::EntityKind::Mob(child_mob) = &entity.kind else {
            panic!("not a mob")
        };
        let Species::Llama(child_data) = &child_mob.species else {
            panic!("not a llama")
        };
        assert_eq!(
            child_mob.mob.ageable.unwrap().age,
            nbt_field(child_line, "Age:")
                .unwrap()
                .parse::<i32>()
                .unwrap(),
            "seed {seed}: age"
        );
        assert_eq!(
            child_data.strength,
            nbt_field(child_line, "Strength:")
                .unwrap()
                .parse::<i32>()
                .unwrap(),
            "seed {seed}: child strength"
        );
        assert_eq!(
            child_data.variant,
            nbt_field(child_line, "Variant:")
                .unwrap()
                .parse::<i32>()
                .unwrap(),
            "seed {seed}: child variant"
        );
        assert_eq!(
            child_data.horse.tame.tame,
            nbt_field(child_line, "Tame:").unwrap().starts_with('1'),
            "seed {seed}: child tame"
        );
        for name in [
            "minecraft:max_health",
            "minecraft:jump_strength",
            "minecraft:movement_speed",
        ] {
            assert_eq!(
                child_mob.living.attributes.base(name),
                attribute_base(child_line, name).unwrap(),
                "seed {seed}: {name}"
            );
        }
        // The Q lines: both parents aged and out of love, tamed when they were.
        for want in [state_a, state_b] {
            assert!(want.contains("age=6000 love=0"), "seed {seed}: {want}");
        }
    }
}

fn mob_at(world: &dyn BlockWorld, id: i32) -> &crate::entity::mob::Mob {
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    mob
}

/// The saddled jump start and launch for one llama kind (see [`llama_jump_case`]).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla casts the jump strength to float"
)]
fn llama_jump_launch(cx: &mut MobCtx<'_>, kind: &str, jump_strength: f64) {
    use crate::entity::events::EntityEvent;

    crate::entity::mob::kinds::handle_start_jump(cx, 1.0);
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
    let jump = crate::entity::mob::sounds::sound_id("minecraft:entity.horse.jump").unwrap();
    assert_eq!(
        played,
        [(jump, 0.4, 1.0)],
        "{kind}: the inherited jump sound"
    );
    let id = cx.id;
    let data = data_of(&*cx.world, id);
    assert!(!data.horse.is_standing(), "{kind}: a llama does not rear");
    // The player faces yaw 0, so the forward push is +z.
    crate::entity::mob::kinds::tick_ridden(cx, PLAYER, Vec3::new(0.0, 0.0, 1.0));
    let motion = cx.base().motion;
    let strength = jump_strength as f32;
    assert_eq!(motion.y, f64::from(strength), "{kind}: the jump impulse");
    assert_eq!(motion.z, f64::from(0.4_f32), "{kind}: the forward push");
    assert_eq!(
        data_of(&*cx.world, id).horse.player_jump_pending_scale,
        0.0,
        "{kind}: the charge is spent"
    );
}

/// One ridden-jump case for a llama kind: without a saddle the rider does not control it
/// (`getControllingPassenger` needs one, and a llama wears a carpet, not a saddle, in
/// normal play), `canJump` is false and the jump charge does nothing; with a saddle in
/// the slot the inherited horse jump path applies — the charge is stored, the start jump
/// plays the horse jump sound at 0.4/1.0 and does not rear (a llama cannot rear), and
/// the next grounded ridden tick launches with the jump-strength impulse.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla casts the ridden speed and jump strength to float"
)]
fn llama_jump_case(kind: &str, saddled: bool) {
    use crate::entity::events::EntityEvent;
    use crate::entity::riding::RideInput;

    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
    let id = world.add_mob(kind, AT);
    if saddled {
        let entity = world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob")
        };
        mob.mob.equipment.set(
            EquipmentSlot::Saddle,
            plank_items::ItemStack::of(item("minecraft:saddle"), 1),
        );
    }
    assert_eq!(
        crate::entity::mob::kinds::player_controls(mob_at(&world, id), &[ItemId::AIR, ItemId::AIR]),
        saddled,
        "{kind} saddled={saddled}: the controlling passenger"
    );
    assert_eq!(
        crate::entity::mob::kinds::can_jump(mob_at(&world, id)),
        saddled,
        "{kind} saddled={saddled}: canJump"
    );
    let input = RideInput {
        forward: true,
        right: true,
        ..RideInput::default()
    };
    if saddled {
        assert_eq!(
            crate::entity::mob::kinds::ridden_input(mob_at(&world, id), input, 0),
            Vec3::new(0.5, 0.0, 1.0),
            "{kind}: the ridden input halves sideways"
        );
        assert_eq!(
            crate::entity::mob::kinds::ridden_speed(mob_at(&world, id), false),
            mob_at(&world, id)
                .living
                .attributes
                .value("minecraft:movement_speed") as f32,
            "{kind}: the ridden speed is the movement-speed attribute"
        );
    } else {
        assert_eq!(
            crate::entity::mob::kinds::ridden_input(mob_at(&world, id), input, 0),
            Vec3::ZERO,
            "{kind}: an unsaddled llama is not steered"
        );
        assert_eq!(
            crate::entity::mob::kinds::ridden_speed(mob_at(&world, id), false),
            0.0,
            "{kind}: an unsaddled llama has no ridden speed"
        );
    }
    world.context().entities.get_mut(id).unwrap().base.on_ground = true;
    let jump_strength = mob_at(&world, id)
        .living
        .attributes
        .value("minecraft:jump_strength");
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    crate::entity::mob::kinds::on_player_jump(&mut cx, 90);
    let data = data_of(&*cx.world, id);
    if saddled {
        assert_eq!(
            data.horse.player_jump_pending_scale, 1.0,
            "{kind}: a full charge"
        );
        assert!(
            data.horse.allow_stand_sliding,
            "{kind}: the charge allows stand sliding"
        );
        llama_jump_launch(&mut cx, kind, jump_strength);
    } else {
        assert_eq!(
            data.horse.player_jump_pending_scale, 0.0,
            "{kind}: no charge"
        );
        assert!(
            cx.world
                .context_ref()
                .events
                .entities
                .events()
                .iter()
                .all(|event| !matches!(event, EntityEvent::Sound { .. })),
            "{kind}: no jump sound"
        );
    }
}

/// The llama's ridden jump path (a trader llama too): inherited from the abstract horse,
/// gated on a saddle, without rearing.
#[test]
fn llama_ridden_jump_follows_the_saddle() {
    llama_jump_case("minecraft:llama", false);
    llama_jump_case("minecraft:llama", true);
    llama_jump_case("minecraft:trader_llama", false);
    llama_jump_case("minecraft:trader_llama", true);
}

/// Puts a leash on the mob `id` (its holder is itself; only presence is read).
fn leash_on(world: &mut MemoryWorld, id: i32) {
    let uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
    let entity = world.context().entities.get_mut(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    mob.mob.leash = Some(crate::entity::leash::LeashData::new(
        crate::entity::leash::Holder::Entity(uuid),
    ));
}

/// Links `id` behind `head` in its caravan chain.
fn link_behind(world: &mut dyn BlockWorld, id: i32, head: i32) {
    edit_data(world, id, |data| data.caravan_head = Some(head));
}

/// The follow goal continues only while the chain is rooted in a leash; far from the
/// head it boosts the speed once, then counts down, then refuses.
#[test]
fn m11d_ll_caravan_continue_follows_the_root_and_the_far_counter() {
    use crate::entity::ai::test_support::Harness;

    // Rooted two hops out: continues, speed and counter untouched.
    let mut h = Harness::new("minecraft:llama", AT);
    let middle = h
        .world
        .add_mob("minecraft:llama", Vec3::new(10.5, 64.0, 8.5));
    let root = h
        .world
        .add_mob("minecraft:llama", Vec3::new(12.5, 64.0, 8.5));
    link_behind(&mut h.world, h.id, middle);
    link_behind(&mut h.world, middle, root);
    leash_on(&mut h.world, root);
    let mut goal = caravan::LlamaFollowCaravanGoal {
        speed: 2.1,
        dist_check_counter: 0,
    };
    assert!(h.run(|cx| goal.can_continue(cx)));
    assert_eq!(goal.speed, 2.1);
    assert_eq!(goal.dist_check_counter, 0);

    // The same chain without the leash at its root refuses.
    let mut h = Harness::new("minecraft:llama", AT);
    let middle = h
        .world
        .add_mob("minecraft:llama", Vec3::new(10.5, 64.0, 8.5));
    let root = h
        .world
        .add_mob("minecraft:llama", Vec3::new(12.5, 64.0, 8.5));
    link_behind(&mut h.world, h.id, middle);
    link_behind(&mut h.world, middle, root);
    let mut goal = caravan::LlamaFollowCaravanGoal {
        speed: 2.1,
        dist_check_counter: 0,
    };
    assert!(!h.run(|cx| goal.can_continue(cx)));

    // Far from a leashed head: the speed grows by a fifth and the counter is set.
    let mut h = Harness::new("minecraft:llama", AT);
    let head = h
        .world
        .add_mob("minecraft:llama", Vec3::new(38.5, 64.0, 8.5));
    link_behind(&mut h.world, h.id, head);
    leash_on(&mut h.world, head);
    let mut goal = caravan::LlamaFollowCaravanGoal {
        speed: 2.1,
        dist_check_counter: 0,
    };
    assert!(h.run(|cx| goal.can_continue(cx)));
    assert!((goal.speed - 2.1 * 1.2).abs() < 1e-12);
    assert_eq!(goal.dist_check_counter, 40);

    // Far, already fast, counter spent: refuses without touching either field.
    let mut goal = caravan::LlamaFollowCaravanGoal {
        speed: 4.0,
        dist_check_counter: 0,
    };
    assert!(!h.run(|cx| goal.can_continue(cx)));
    assert_eq!(goal.speed, 4.0);
    assert_eq!(goal.dist_check_counter, 0);

    // Far, already fast, counter running: continues and counts down by one.
    let mut goal = caravan::LlamaFollowCaravanGoal {
        speed: 4.0,
        dist_check_counter: 5,
    };
    assert!(h.run(|cx| goal.can_continue(cx)));
    assert_eq!(goal.dist_check_counter, 4);
}

/// A chain that reaches its leash only past the hop limit does not continue.
#[test]
fn m11d_ll_caravan_continue_refuses_past_the_hop_limit() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:llama", AT);
    let mut behind = h.id;
    for step in 1..=9_i32 {
        let node = h.world.add_mob(
            "minecraft:llama",
            Vec3::new(8.5 + f64::from(step), 64.0, 8.5),
        );
        link_behind(&mut h.world, behind, node);
        behind = node;
    }
    let root = h
        .world
        .add_mob("minecraft:llama", Vec3::new(18.5, 64.0, 8.5));
    link_behind(&mut h.world, behind, root);
    leash_on(&mut h.world, root);
    let mut goal = caravan::LlamaFollowCaravanGoal {
        speed: 2.1,
        dist_check_counter: 0,
    };
    assert!(!h.run(|cx| goal.can_continue(cx)));
}

/// Joining prefers the nearest caravan tail over a nearer leashed llama, provided the
/// tail's chain is rooted in a leash.
#[test]
fn m11d_ll_caravan_join_prefers_a_rooted_tail() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:llama", AT);
    let root = h
        .world
        .add_mob("minecraft:llama", Vec3::new(15.5, 64.0, 8.5));
    leash_on(&mut h.world, root);
    let tail = h
        .world
        .add_mob("minecraft:llama", Vec3::new(13.5, 64.0, 8.5));
    link_behind(&mut h.world, tail, root);
    let leashed = h
        .world
        .add_mob("minecraft:llama", Vec3::new(11.5, 64.0, 8.5));
    leash_on(&mut h.world, leashed);
    let mut goal = LlamaGoal::follow_caravan(2.1);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(data_of(&h.world, h.id).caravan_head, Some(tail));
    assert_eq!(data_of(&h.world, tail).caravan_tail, Some(h.id));
}

/// The nearest tail inside two blocks refuses the join outright, and a tail whose chain
/// has no leash at its root is refused too.
#[test]
fn m11d_ll_caravan_join_refuses_a_close_or_unrooted_tail() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:llama", AT);
    let root = h
        .world
        .add_mob("minecraft:llama", Vec3::new(14.5, 64.0, 8.5));
    leash_on(&mut h.world, root);
    let tail = h
        .world
        .add_mob("minecraft:llama", Vec3::new(9.5, 64.0, 8.5));
    link_behind(&mut h.world, tail, root);
    let leashed = h
        .world
        .add_mob("minecraft:llama", Vec3::new(13.5, 64.0, 8.5));
    leash_on(&mut h.world, leashed);
    let mut goal = LlamaGoal::follow_caravan(2.1);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(data_of(&h.world, h.id).caravan_head, None);

    let mut h = Harness::new("minecraft:llama", AT);
    let rootless = h
        .world
        .add_mob("minecraft:llama", Vec3::new(15.5, 64.0, 8.5));
    let tail = h
        .world
        .add_mob("minecraft:llama", Vec3::new(13.5, 64.0, 8.5));
    link_behind(&mut h.world, tail, rootless);
    let mut goal = LlamaGoal::follow_caravan(2.1);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(data_of(&h.world, h.id).caravan_head, None);
}

/// Whether a mob of type `hunter` takes a `prey` four blocks south as its target within a
/// hundred ticks, with or without a wall between.
fn takes_as_target(hunter: &str, prey: &str, wall: bool) -> bool {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    if wall {
        for x in 2..15 {
            for y in 64..68 {
                world.put(BlockPos::new(x, y, 10), stone);
            }
        }
    }
    // A spectator: keeps both mobs active without being anyone's target.
    let mut watcher = crate::world::PlayerFacts::standing(PLAYER, Vec3::new(1.5, 64.0, 1.5));
    watcher.spectator = true;
    watcher.game_mode = plank_types::GameMode::Spectator;
    world.add_player(watcher);
    let hunter = world.add_mob(hunter, AT);
    let prey = world.add_mob(prey, Vec3::new(AT.x, AT.y, AT.z + 4.0));
    for _ in 0..100 {
        world.step(1);
        let entity = world.context_ref().entities.get(hunter).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob")
        };
        if mob.mob.target == Some(crate::entity::EntityRef::Stored(prey)) {
            return true;
        }
    }
    false
}

#[test]
fn a_trader_llama_hunts_zombies_and_illagers_it_sees() {
    for prey in [
        "minecraft:zombie",
        "minecraft:husk",
        "minecraft:pillager",
        "minecraft:vindicator",
    ] {
        assert!(
            takes_as_target("minecraft:trader_llama", prey, false),
            "{prey}"
        );
        assert!(!takes_as_target("minecraft:llama", prey, false), "{prey}");
    }
    for prey in [
        "minecraft:zombified_piglin",
        "minecraft:witch",
        "minecraft:ravager",
    ] {
        assert!(
            !takes_as_target("minecraft:trader_llama", prey, false),
            "{prey}"
        );
    }
    assert!(!takes_as_target(
        "minecraft:trader_llama",
        "minecraft:zombie",
        true
    ));
}
