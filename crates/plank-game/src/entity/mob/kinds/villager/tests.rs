//! VC's tests for the villager: data, inventory, professions and metadata (`m11e_vc_*`).

use plank_items::components::records::VillagerFood;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::VillagerState;
use super::data::{self, PROFESSIONS, TYPES, VillagerData, VillagerInventory};
use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};
use crate::entity::events::EntityEvent;
use crate::entity::mob::MobCtx;
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, mob::species::Species};
use crate::util::java_random::JavaRandom;
use crate::village::offers::MerchantOffers;
use crate::village::poi::PoiKind;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn villager_type(name: &str) -> u32 {
    data::registry_id(TYPES, &format!("minecraft:{name}"))
}

fn profession(name: &str) -> u32 {
    data::registry_id(PROFESSIONS, &format!("minecraft:{name}"))
}

fn stack(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

/// A bread stack with a `villager_food` nutrition.
fn food(nutrition: i32, count: i32) -> ItemStack {
    let mut stack = stack("minecraft:bread", count);
    stack.set(
        ComponentType::VILLAGER_FOOD,
        ComponentValue::VillagerFood(VillagerFood { nutrition }),
    );
    stack
}

fn stack_tag(stack: &ItemStack) -> Tag {
    Tag::Compound(stack.to_nbt().unwrap())
}

fn store_mob(world: &dyn BlockWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.as_ref(),
        _ => panic!("not a mob"),
    }
}

fn store_mob_mut(world: &mut dyn BlockWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.as_mut(),
        _ => panic!("not a mob"),
    }
}

fn state_of(world: &dyn BlockWorld, id: i32) -> &VillagerState {
    super::state(store_mob(world, id)).unwrap()
}

fn state_of_mut(world: &mut dyn BlockWorld, id: i32) -> &mut VillagerState {
    super::state_mut(store_mob_mut(world, id)).unwrap()
}

/// The first stored mob whose species satisfies `pred` (id and species).
fn find_species(world: &dyn BlockWorld, pred: impl Fn(&Species) -> bool) -> Option<(i32, Species)> {
    world.context_ref().entities.iter().find_map(|entity| {
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        pred(&mob.species).then(|| (entity.base.id, mob.species.clone()))
    })
}

fn offers_with_one_recipe() -> MerchantOffers {
    let nbt = Compound::new().with(
        "Offers",
        Tag::Compound(Compound::new().with(
            "Recipes",
            Tag::List(vec![Tag::Compound(Compound::new().with("xp", 3))]),
        )),
    );
    MerchantOffers::from_nbt(&nbt).unwrap()
}

// =============================================================================================
// VillagerData
// =============================================================================================

#[test]
fn m11e_vc_data_defaults_and_levels() {
    let default = VillagerData::default();
    assert_eq!(default.villager_type, villager_type("plains"));
    assert_eq!(default.profession, profession("none"));
    assert_eq!(default.level, 1);

    // The record constructor clamps the level to at least 1.
    assert_eq!(VillagerData::new(0, 0, 0).level, 1);
    assert_eq!(VillagerData::new(0, 0, -7).level, 1);
    assert_eq!(VillagerData::default().with_level(0).level, 1);

    // canLevelUp is 1..=4; the thresholds are {0, 10, 70, 150, 250}.
    assert!(!VillagerData::can_level_up(0));
    assert!(VillagerData::can_level_up(1));
    assert!(VillagerData::can_level_up(4));
    assert!(!VillagerData::can_level_up(5));
    assert_eq!(VillagerData::min_xp_per_level(1), 0);
    assert_eq!(VillagerData::max_xp_per_level(1), 10);
    assert_eq!(VillagerData::min_xp_per_level(2), 10);
    assert_eq!(VillagerData::max_xp_per_level(4), 250);
    assert_eq!(VillagerData::min_xp_per_level(5), 0);
    assert_eq!(VillagerData::max_xp_per_level(5), 0);
}

#[test]
fn m11e_vc_data_codec_round_trips_and_clamps() {
    let data = VillagerData::new(villager_type("taiga"), profession("mason"), 3);
    let mut nbt = data.write();
    let keys: Vec<&str> = nbt.iter().map(|(key, _)| key).collect();
    assert_eq!(
        keys,
        ["type", "profession", "level"],
        "the codec's field order"
    );
    assert_eq!(VillagerData::read(&nbt), data);

    // Missing fields keep the defaults; a level below 1 reads as 1.
    nbt.remove("type");
    nbt.remove("profession");
    nbt.insert("level", 0);
    let read = VillagerData::read(&nbt);
    assert_eq!(read.villager_type, villager_type("plains"));
    assert_eq!(read.profession, profession("none"));
    assert_eq!(read.level, 1);

    // An unknown profession keeps the current value (the codec's orElse is only for absence).
    let mut unknown = Compound::new();
    unknown.insert(
        "profession",
        Tag::String("minecraft:not_a_profession".into()),
    );
    assert_eq!(VillagerData::read(&unknown).profession, profession("none"));

    // The wire form is three var-ints.
    let encoded = data.encode();
    assert_eq!(encoded.len(), 3);
}

#[test]
fn m11e_vc_professions_carry_the_source_metadata() {
    assert_eq!(
        data::profession_id("minecraft:farmer"),
        Some(profession("farmer"))
    );
    assert_eq!(data::profession_id("mason"), Some(profession("mason")));
    assert_eq!(data::profession_id("minecraft:nope"), None);

    let farmer = data::profession_metadata(profession("farmer"));
    assert_eq!(
        farmer.held_job_site,
        Some(crate::village::poi::PoiKind::Farmer)
    );
    assert_eq!(farmer.acquirable_job_site, data::AcquirableJobSite::Own);
    assert!(
        farmer.acquirable_matches(crate::village::poi::PoiKind::Farmer),
        "a farmer acquires only a composter"
    );
    assert!(
        !farmer.acquirable_matches(crate::village::poi::PoiKind::Librarian),
        "a farmer does not acquire a lectern"
    );
    assert_eq!(farmer.secondary_poi, ["minecraft:farmland"]);
    assert!(data::VillagerInventory::profession_wants(
        profession("farmer"),
        ItemId::from_name("minecraft:bone_meal").unwrap()
    ));

    let none = data::profession_metadata(profession("none"));
    assert_eq!(none.held_job_site, None);
    assert_eq!(none.acquirable_job_site, data::AcquirableJobSite::Any);
    assert!(none.acquirable_matches(crate::village::poi::PoiKind::Librarian));
    let nitwit = data::profession_metadata(profession("nitwit"));
    assert_eq!(nitwit.held_job_site, None);
    assert_eq!(nitwit.acquirable_job_site, data::AcquirableJobSite::None);
    assert!(!nitwit.acquirable_matches(crate::village::poi::PoiKind::Librarian));

    // Every profession of the registry has metadata, and each working one holds its POI.
    let registry = plank_data::registry::static_registry(PROFESSIONS).unwrap();
    assert_eq!(registry.entries.len(), data::PROFESSION_METADATA.len());
    for (id, entry) in registry.entries.iter().enumerate() {
        let meta = data::profession_metadata(u32::try_from(id).unwrap());
        if *entry != "minecraft:none" && *entry != "minecraft:nitwit" {
            assert!(meta.held_job_site.is_some(), "{entry}");
        }
    }
}

#[test]
fn m11e_vc_type_by_biome_is_the_source_map() {
    let cases = [
        ("minecraft:desert", "minecraft:desert"),
        ("minecraft:badlands", "minecraft:desert"),
        ("minecraft:jungle", "minecraft:jungle"),
        ("minecraft:savanna", "minecraft:savanna"),
        ("minecraft:snowy_taiga", "minecraft:snow"),
        ("minecraft:frozen_peaks", "minecraft:snow"),
        ("minecraft:swamp", "minecraft:swamp"),
        ("minecraft:mangrove_swamp", "minecraft:swamp"),
        ("minecraft:taiga", "minecraft:taiga"),
        ("minecraft:windswept_hills", "minecraft:taiga"),
        ("minecraft:plains", "minecraft:plains"),
        ("minecraft:flower_forest", "minecraft:plains"),
    ];
    for (biome, expected) in cases {
        assert_eq!(
            crate::entity::mob::kinds::zombie_villager::type_for_biome(biome),
            expected,
            "{biome}"
        );
        assert!(
            plank_data::registry::static_registry(TYPES)
                .unwrap()
                .id_of(expected)
                .is_some()
        );
    }
    // MV-B2: 26.4 maps the ice caves to the snow type; the biome does not exist in 26.3.
    assert_eq!(
        crate::entity::mob::kinds::zombie_villager::type_for_biome("minecraft:ice_caves"),
        "minecraft:plains"
    );
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        assert_eq!(
            crate::entity::mob::kinds::zombie_villager::type_for_biome("minecraft:ice_caves"),
            "minecraft:snow"
        );
    });
}

// =============================================================================================
// Inventory
// =============================================================================================

#[test]
fn m11e_vc_inventory_loads_like_item_list() {
    let nbt = Compound::new().with(
        "Inventory",
        Tag::List(vec![
            stack_tag(&stack("minecraft:bread", 3)),
            stack_tag(&stack("minecraft:bread", 64)),
            stack_tag(&stack("minecraft:emerald", 5)),
        ]),
    );
    let mut inventory = VillagerInventory::default();
    inventory.load(&nbt);
    // The first stack fills slot 0; the second merges up to 64 and puts 3 in slot 1; the
    // emerald takes slot 2.
    assert_eq!(inventory.get_item(0).count(), 64);
    assert_eq!(inventory.get_item(1).count(), 3);
    assert_eq!(
        inventory.get_item(2).item(),
        ItemId::from_name("minecraft:emerald").unwrap()
    );
    assert_eq!(inventory.len(), 3);

    // Saving writes the non-empty stacks in slot order, without slot indices.
    let mut out = Compound::new();
    inventory.save(&mut out);
    let list = out.list("Inventory").unwrap();
    assert_eq!(list.len(), 3);
    assert!(matches!(list[0], Tag::Compound(_)));
    assert_eq!(
        ItemStack::from_nbt(list[0].as_compound().unwrap())
            .unwrap()
            .count(),
        64
    );

    // An absent list saves as the empty list.
    let mut out = Compound::new();
    VillagerInventory::default().save(&mut out);
    assert_eq!(out.get("Inventory"), Some(&Tag::List(Vec::new())));
}

#[test]
fn m11e_vc_inventory_adds_and_removes() {
    let mut inventory = VillagerInventory::default();
    let bread = stack("minecraft:bread", 60);
    assert!(inventory.can_add_item(&bread));
    assert!(inventory.add_item(bread.clone()).is_empty());
    // Slot 0 holds 60; another 10 bread fills slot 0 to 64 and slot 1 with 6.
    let leftover = inventory.add_item(stack("minecraft:bread", 10));
    assert!(leftover.is_empty());
    assert_eq!(inventory.get_item(0).count(), 64);
    assert_eq!(inventory.get_item(1).count(), 6);

    // A full inventory refuses more.
    for _ in 0..7 {
        inventory.add_item(stack("minecraft:stone", 64));
    }
    assert!(!inventory.can_add_item(&stack("minecraft:dirt", 1)));
    let leftover = inventory.add_item(stack("minecraft:dirt", 1));
    assert_eq!(leftover.count(), 1);

    // Removing splits a slot and empties it when exhausted.
    assert_eq!(inventory.remove_item(0, 10).count(), 10);
    assert_eq!(inventory.get_item(0).count(), 54);
    assert_eq!(inventory.remove_item(0, 100).count(), 54);
    assert!(inventory.get_item(0).is_empty());
    assert_eq!(inventory.remove_item_no_update(1).count(), 6);
    assert!(inventory.get_item(1).is_empty());
}

#[test]
fn m11e_vc_inventory_counts_food_and_keeps_unknown_entries() {
    let mut inventory = VillagerInventory::default();
    inventory.add_item(food(4, 2));
    inventory.add_item(stack("minecraft:emerald", 3));
    assert_eq!(inventory.count_food_points(), 8);
    assert!(inventory.has_any_matching(|stack| stack.item().name() == "minecraft:emerald"));
    assert!(!inventory.has_any_matching(|stack| stack.item().name() == "minecraft:diamond"));

    // An entry the item codec cannot read stays exactly as stored.
    let opaque = Tag::Int(7);
    let nbt = Compound::new().with("Inventory", Tag::List(vec![opaque.clone()]));
    let mut kept = VillagerInventory::default();
    kept.load(&nbt);
    assert_eq!(kept.len(), 1);
    // It occupies its slot: adding an item does not overwrite it.
    kept.add_item(stack("minecraft:bread", 1));
    let mut out = Compound::new();
    kept.save(&mut out);
    assert_eq!(out.list("Inventory").unwrap()[0], opaque);
    assert_eq!(out.list("Inventory").unwrap().len(), 2);
}

// =============================================================================================
// State
// =============================================================================================

#[test]
fn m11e_vc_state_codec_round_trips() {
    let mut state = VillagerState {
        offers: Some(offers_with_one_recipe()),
        data: VillagerData::new(villager_type("taiga"), profession("mason"), 3),
        finalized: true,
        food_level: 4,
        xp: 42,
        last_restock: 1234,
        last_gossip_decay: 5678,
        restocks_today: 2,
        ..VillagerState::default()
    };
    state.inventory.add_item(food(2, 3));
    let mut out = Compound::new();
    state.save(&mut out);
    let keys: Vec<&str> = out.iter().map(|(key, _)| key).collect();
    assert_eq!(keys, super::KEYS, "the source save order");
    let mut back = VillagerState::default();
    back.load(&out);
    assert_eq!(back, state);
}

#[test]
fn m11e_vc_set_data_drops_offers_on_a_profession_change() {
    let mut state = VillagerState {
        offers: Some(offers_with_one_recipe()),
        ..VillagerState::default()
    };
    let same = state.data;
    state.set_data(same);
    assert!(
        state.offers.is_some(),
        "the same profession keeps the offers"
    );
    state.set_data(same.with_profession(profession("farmer")));
    assert!(state.offers.is_none(), "another profession drops them");
}

#[test]
fn m11e_vc_level_up_thresholds() {
    let mut state = VillagerState::default();
    assert_eq!(state.data.level, 1);
    assert!(!state.should_increase_level());
    state.xp = 9;
    assert!(!state.should_increase_level());
    state.xp = 10;
    assert!(state.should_increase_level());
    assert!(state.increase_level());
    assert_eq!(state.data.level, 2);
    state.xp = 69;
    assert!(!state.should_increase_level());
    state.xp = 70;
    assert!(state.should_increase_level());
    // Level 5 never levels up.
    state.data.level = 5;
    state.xp = 1000;
    assert!(!state.should_increase_level());
    assert!(!state.increase_level());
}

#[test]
fn m11e_vc_restock_counters() {
    let mut state = VillagerState::default();
    assert!(state.allowed_to_restock(0));
    state.note_restock(100);
    assert_eq!((state.last_restock, state.restocks_today), (100, 1));
    assert!(!state.allowed_to_restock(100 + VillagerState::RESTOCK_COOLDOWN));
    assert!(state.allowed_to_restock(100 + VillagerState::RESTOCK_COOLDOWN + 1));
    state.note_restock(2500);
    assert_eq!(state.restocks_today, 2);
    assert!(!state.allowed_to_restock(100_000), "two a day at most");

    // A new day resets the count (the timeline period advanced).
    state.last_restock_check_day = 3;
    assert!(state.restock_clock(2500, 4));
    assert_eq!(state.restocks_today, 0);
    assert_eq!(state.last_restock, 2500);

    // The half day alone resets too.
    state.restocks_today = 2;
    state.last_restock = 0;
    state.last_restock_check_day = 0;
    assert!(state.restock_clock(VillagerState::HALF_DAY + 1, 0));
    assert_eq!(state.restocks_today, 0);

    // The missed updates are the restocks the day did not do.
    state.restocks_today = 0;
    assert_eq!(state.missed_restock_updates(), 2);
    state.restocks_today = 2;
    assert_eq!(state.missed_restock_updates(), 0);
}

#[test]
fn m11e_vc_gossip_clocks() {
    use crate::village::gossip::GossipType;

    let mut state = VillagerState::default();
    state.gossips.add(7, GossipType::Trading, 10);
    // The first call only records the time; the decay is 24000 ticks later.
    state.maybe_decay_gossip(100);
    assert_eq!(state.last_gossip_decay, 100);
    state.maybe_decay_gossip(100 + 24_000 - 1);
    assert_eq!(state.gossips.reputation_of(7).get(GossipType::Trading), 10);
    state.maybe_decay_gossip(100 + 24_000);
    assert_eq!(
        state.gossips.reputation_of(7).get(GossipType::Trading),
        8,
        "the trading decay is 2"
    );
    assert_eq!(state.last_gossip_decay, 100 + 24_000);

    // Reputation is each value times its type's weight.
    let mut state = VillagerState::default();
    state.gossips.add(9, GossipType::MajorPositive, 4);
    state.gossips.add(9, GossipType::MinorNegative, 3);
    assert_eq!(state.player_reputation(9), 4 * 5 - 3);
    assert_eq!(state.player_reputation(10), 0);
}

#[test]
fn m11e_vc_food_eating() {
    let mut state = VillagerState::default();
    state.inventory.add_item(food(4, 2));
    assert_eq!(state.count_food_points(), 8);
    assert!(state.hungry());
    state.food_level = 10;
    state.eat_until_full();
    assert_eq!(state.food_level, 14, "one item fills it");
    assert_eq!(state.count_food_points(), 4, "one item left");
    state.eat_and_digest_food();
    assert_eq!(state.food_level, 2, "digesting 12");
    assert!(state.wants_more_food());
    assert!(!state.has_excess_food());
    state.inventory.add_item(food(4, 6));
    assert!(state.has_excess_food());
    assert!(!state.can_breed(false, -1), "a baby cannot breed");
    assert!(state.can_breed(false, 0));
    assert!(!state.can_breed(true, 0), "a sleeping villager cannot");
}

// =============================================================================================
// Metadata
// =============================================================================================

#[test]
fn m11e_vc_metadata_sync() {
    use crate::entity::data::{DataValue, SynchedData, index};

    let type_id = type_of("villager");
    let mut state = VillagerState::default();
    let mut synched = SynchedData::default();
    super::sync_data(type_id, &state, &mut synched);
    assert!(synched.values().is_empty(), "the defaults are not sent");

    state.data = VillagerData::new(villager_type("snow"), profession("cleric"), 2);
    state.finalized = true;
    state.unhappy_counter = 7;
    super::sync_data(type_id, &state, &mut synched);
    let slot = |name: &str| index(type_id, name).unwrap();
    assert_eq!(
        synched.get(slot("DATA_UNHAPPY_COUNTER")),
        Some(&DataValue::Int(7))
    );
    assert_eq!(
        synched.get(slot("DATA_VILLAGER_DATA")),
        Some(&DataValue::Encoded(state.data.encode()))
    );
    assert_eq!(
        synched.get(slot("DATA_VILLAGER_DATA_FINALIZED")),
        Some(&DataValue::Boolean(true))
    );

    // Back to the defaults (a job lost): the slot is overwritten with the default's wire
    // form and packed, so the clients drop the outfit.
    let _ = synched.pack_dirty();
    state.data = VillagerData::default();
    super::sync_data(type_id, &state, &mut synched);
    let packed = synched.pack_dirty();
    assert!(
        packed.contains(&(
            slot("DATA_VILLAGER_DATA"),
            DataValue::Encoded(VillagerData::default().encode())
        )),
        "the reset is sent: {packed:?}"
    );

    // Fresh defaults stay unsent.
    let mut synched = SynchedData::default();
    super::sync_data(type_id, &VillagerState::default(), &mut synched);
    assert!(synched.values().is_empty());
}

// =============================================================================================
// Age and finalize
// =============================================================================================

#[test]
fn m11e_vc_baby_villager_grows() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    assert!(store_mob(&world, id).mob.ageable.is_some());
    if let Some(ageable) = store_mob_mut(&mut world, id).mob.ageable.as_mut() {
        ageable.age = -1;
    }
    assert!(store_mob(&world, id).is_baby());
    // The baby's box is the source's 0.49 x 0.98 with eye height 0.63.
    let species = store_mob(&world, id).species.clone();
    assert_eq!(
        crate::entity::mob::dimensions(type_of("villager"), &species, true),
        (0.49, 0.98, 0.63)
    );

    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    crate::entity::mob::breeding::age_step(&mut cx);
    assert_eq!(store_mob(cx.world, id).mob.ageable.unwrap().age, 0);
    assert!(!store_mob(cx.world, id).is_baby(), "an adult again");
}

#[test]
fn m11e_vc_finalize_sets_the_biome_type_once() {
    use crate::entity::mob::spawn::{self, SpawnGroupData};
    use crate::hooks::SpawnReason;

    let mut world = MemoryWorld::new();
    let type_id = type_of("villager");
    let mut entity = spawn::create(&mut world, type_id, Vec3::new(0.5, 64.0, 0.5));
    spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut SpawnGroupData::default(),
    );
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("a mob")
    };
    let state = super::state(mob).unwrap();
    assert!(state.finalized);
    // No chunk is loaded in this world: the biome id 0 is the badlands, a desert type.
    assert_eq!(state.data.villager_type, villager_type("desert"));
    assert!(!mob.is_baby(), "the villager group never spawns a baby");

    // A finalized villager keeps its type on a later finalize.
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let Some(state) = super::state_mut(mob)
    {
        state.data.villager_type = villager_type("taiga");
    }
    spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut SpawnGroupData::default(),
    );
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("a mob")
    };
    assert_eq!(
        super::state(mob).unwrap().data.villager_type,
        villager_type("taiga")
    );
}

// =============================================================================================
// Conversions
// =============================================================================================

#[test]
fn m11e_vc_lightning_turns_a_villager_into_a_witch() {
    use crate::entity::lightning::ThunderOutcome;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(super::thunder_hit(&mut cx, 0), ThunderOutcome::Handled);
    assert!(cx.world.context_ref().entities.get(id).is_none());
    let (witch_id, witch) = find_species(cx.world, |s| matches!(s, Species::Witch(_)))
        .expect("a witch where the villager was");
    let witch_mob = store_mob(cx.world, witch_id);
    assert!(matches!(witch, Species::Witch(_)));
    assert!(witch_mob.mob.persistence_required);

    // Peaceful takes the base hit and keeps the villager.
    let mut world = MemoryWorld::new();
    world.set_environment(crate::world::Environment {
        difficulty: 0,
        ..crate::world::Environment::default()
    });
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(super::thunder_hit(&mut cx, 0), ThunderOutcome::Base);
    assert!(cx.world.context_ref().entities.get(id).is_some());
}

/// `ConversionType.SINGLE`: a villager riding a minecart struck by lightning becomes a
/// witch still riding the minecart.
#[test]
fn a_villager_in_a_minecart_struck_by_lightning_stays_in_the_cart_as_a_witch() {
    use crate::entity::lightning::ThunderOutcome;
    use crate::entity::vehicle::minecart;
    use crate::entity::vehicle::record::MinecartKind;

    let mut world = MemoryWorld::new();
    let at = Vec3::new(0.5, 64.0, 0.5);
    let cart =
        minecart::spawn(&mut world, MinecartKind::Rideable, at, Vec3::ZERO).expect("a minecart");
    let id = world.add_mob("minecraft:villager", at);
    assert!(
        crate::entity::mount::mount(&mut world, id, cart),
        "the villager rides"
    );
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(super::thunder_hit(&mut cx, 0), ThunderOutcome::Handled);
    assert!(
        cx.world.context_ref().entities.get(id).is_none(),
        "the villager left"
    );
    let (witch_id, _) = find_species(cx.world, |species| matches!(species, Species::Witch(_)))
        .expect("a witch where the villager was");
    let cart_entity = cx.world.context_ref().entities.get(cart).expect("the cart");
    assert_eq!(
        cart_entity.base.passenger_ids,
        vec![witch_id],
        "the witch rides the cart"
    );
    assert_eq!(
        cx.world
            .context_ref()
            .entities
            .get(witch_id)
            .unwrap()
            .base
            .vehicle,
        Some(cart),
        "the cart is the witch's vehicle"
    );
}

/// The four places of a villager, each with one ticket taken by it.
const PLACES: [(MemoryId, PoiKind, BlockPos); 4] = [
    (MemoryId::Home, PoiKind::Home, BlockPos::new(1, 64, 5)),
    (MemoryId::JobSite, PoiKind::Farmer, BlockPos::new(2, 64, 5)),
    (
        MemoryId::PotentialJobSite,
        PoiKind::Librarian,
        BlockPos::new(3, 64, 5),
    ),
    (
        MemoryId::MeetingPoint,
        PoiKind::Meeting,
        BlockPos::new(4, 64, 5),
    ),
];

/// A farmer whose memories name [`PLACES`] in `dimension`; `kinds` stand there.
fn villager_with_places(dimension: &str, kinds: [PoiKind; 4]) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.set_environment(crate::world::Environment {
        difficulty: 3,
        ..crate::world::Environment::default()
    });
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let state = state_of_mut(&mut world, id);
    state.data = VillagerData::new(villager_type("plains"), profession("farmer"), 1);
    state.set_trading_player(Some(9));
    for ((memory, _, pos), kind) in PLACES.into_iter().zip(kinds) {
        world.poi_mut().add(pos, kind);
        world
            .poi_mut()
            .take(|k| k == kind, |_, at| at == pos, pos, 1, id)
            .unwrap();
        let brain = store_mob_mut(&mut world, id)
            .ai
            .as_mut()
            .unwrap()
            .brain
            .as_deref_mut()
            .unwrap();
        brain.memories.set(
            memory,
            MemoryValue::GlobalPos {
                dimension: dimension.to_owned(),
                pos,
            },
        );
    }
    (world, id)
}

const FITTING: [PoiKind; 4] = [PLACES[0].1, PLACES[1].1, PLACES[2].1, PLACES[3].1];

/// The tickets still taken at [`PLACES`].
fn taken(world: &MemoryWorld) -> [i32; 4] {
    PLACES.map(|(_, _, pos)| {
        let pois = world.poi().unwrap();
        pois.get_type(pos).unwrap().max_tickets() - pois.free_tickets(pos).unwrap()
    })
}

fn customer(world: &MemoryWorld, id: i32) -> Option<bool> {
    world.context_ref().entities.get(id)?;
    Some(state_of(world, id).is_trading())
}

fn kill(world: &mut MemoryWorld, id: i32) {
    let source = crate::living::damage::DamageSource::of("minecraft:generic_kill");
    crate::entity::mob::death::die(world, id, &source);
}

/// `Villager.die`: the places are free and the customer is gone at the moment of death, while
/// the body still lies there.
#[test]
fn a_dying_villager_gives_its_places_back_at_once() {
    let (mut world, id) = villager_with_places("minecraft:overworld", FITTING);
    assert_eq!(taken(&world), [1; 4]);
    kill(&mut world, id);
    assert_eq!(customer(&world, id), Some(false), "the body is still there");
    assert_eq!(taken(&world), [0; 4]);
    let brain = store_mob(&world, id).ai.as_ref().unwrap().brain.as_ref();
    assert!(
        PLACES
            .iter()
            .all(|(memory, ..)| brain.unwrap().memories.has(*memory)),
        "the memories stay"
    );
    // Another villager takes the job.
    let job = PLACES[1].2;
    assert!(
        world
            .poi_mut()
            .take(|k| k == PoiKind::Farmer, |_, _| true, job, 1, id + 1)
            .is_some()
    );
    // The body's removal frees nothing a second time.
    crate::entity::mob::remove_mob(&mut world, id, crate::entity::RemovalReason::Killed);
    assert_eq!(taken(&world), [0, 1, 0, 0]);
}

/// The place must still be what the memory says, the job site one of the own profession.
#[test]
fn a_dying_villager_leaves_places_of_another_type_alone() {
    let others = [
        PoiKind::Meeting,
        PoiKind::Librarian,
        PoiKind::Home,
        PoiKind::Farmer,
    ];
    let (mut world, id) = villager_with_places("minecraft:overworld", others);
    kill(&mut world, id);
    assert_eq!(taken(&world), [1; 4]);
}

/// A place of another level is not looked for here; the application gets it, in vanilla's
/// order.
#[test]
fn a_dying_villager_asks_for_its_places_of_another_level() {
    let (mut world, id) = villager_with_places("minecraft:the_nether", FITTING);
    kill(&mut world, id);
    assert_eq!(taken(&world), [1; 4]);
    let asked: Vec<(String, MemoryId, BlockPos)> = world
        .context()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::ReleasePoi { dimension, claim } => {
                Some((dimension.clone(), claim.memory, claim.pos))
            }
            _ => None,
        })
        .collect();
    let wanted: Vec<_> = PLACES
        .iter()
        .map(|(memory, _, pos)| ("minecraft:the_nether".to_owned(), *memory, *pos))
        .collect();
    assert_eq!(asked, wanted);
}

/// A hit by a player is gossip of the villager that was hit: it goes through the damage
/// pipeline, which runs without the player port.
#[test]
fn a_villager_hit_by_a_player_gossips_about_it() {
    use crate::entity::EntityRef;
    use crate::village::gossip::GossipType;

    let mut world = MemoryWorld::new();
    let mut player = crate::world::PlayerFacts::standing(9000, Vec3::new(1.5, 64.0, 2.5));
    player.uuid = 0xabc;
    world.set_players(vec![player]);
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let source = crate::living::damage::DamageSource {
        causing: Some(EntityRef::Player(9000)),
        direct: Some(EntityRef::Player(9000)),
        ..crate::living::damage::DamageSource::of("minecraft:player_attack")
    };
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 1.0);
    assert!(outcome.hurt);
    let gossips = &state_of(&world, id).gossips;
    assert_eq!(gossips.value(0xabc, GossipType::MinorNegative), Some(25));
}

/// Only the entity responsible for the damage is gossiped about (`resolveMobResponsibleForDamage`):
/// a `#no_anger` ram (a goat's `mob_attack_no_aggro`) and a causing entity that is not living
/// leave the reputation alone.
#[test]
fn a_villager_gossips_only_about_the_responsible_mob() {
    use crate::entity::EntityRef;
    use crate::village::gossip::GossipType;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let goat = world.add_mob("minecraft:goat", Vec3::new(1.5, 64.0, 0.5));
    let goat_uuid = world.context_ref().entities.get(goat).unwrap().base.uuid;
    // A goat's ram: a living source, but #no_anger.
    let ram = crate::living::damage::DamageSource {
        causing: Some(EntityRef::Stored(goat)),
        direct: Some(EntityRef::Stored(goat)),
        ..crate::living::damage::DamageSource::of("minecraft:mob_attack_no_aggro")
    };
    assert!(crate::entity::mob::living::hurt_stored(&mut world, id, &ram, 1.0).hurt);
    assert_eq!(
        state_of(&world, id)
            .gossips
            .value(goat_uuid, GossipType::MinorNegative),
        None
    );
    // A causing entity that is not living: an armor stand.
    {
        let mob = store_mob_mut(&mut world, id);
        mob.living.invulnerable_time = 0;
        mob.living.damage_cooldown = 0;
    }
    let stand = crate::entity::static_entity::place::spawn(
        &mut world,
        crate::entity::static_entity::armor_stand::new_raw(Vec3::new(1.5, 64.0, 1.5), 0.0, None),
    )
    .unwrap();
    let stand_uuid = world.context_ref().entities.get(stand).unwrap().base.uuid;
    let stood = crate::living::damage::DamageSource {
        causing: Some(EntityRef::Stored(stand)),
        direct: Some(EntityRef::Stored(stand)),
        ..crate::living::damage::DamageSource::of("minecraft:mob_attack")
    };
    assert!(crate::entity::mob::living::hurt_stored(&mut world, id, &stood, 1.0).hurt);
    assert_eq!(
        state_of(&world, id)
            .gossips
            .value(stand_uuid, GossipType::MinorNegative),
        None
    );
}

/// A villager dies by `causing` next to another one in plain sight and one behind a wall;
/// what each of them then says about `murderer`.
fn gossip_after_a_murder(
    world: &mut MemoryWorld,
    causing: Option<crate::entity::EntityRef>,
    murderer: u128,
) -> [Option<i32>; 2] {
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::NearestVisible;
    use crate::village::gossip::GossipType;

    let victim = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let witness = world.add_mob("minecraft:villager", Vec3::new(4.5, 64.0, 0.5));
    let hidden = world.add_mob("minecraft:villager", Vec3::new(-3.5, 64.0, 0.5));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for y in 63..68 {
        for z in -3..4 {
            world.put(BlockPos::new(-2, y, z), stone);
        }
    }
    let brain = store_mob_mut(world, victim)
        .ai
        .as_mut()
        .unwrap()
        .brain
        .as_deref_mut()
        .unwrap();
    brain.memories.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(vec![
            EntityRef::Stored(hidden),
            EntityRef::Stored(witness),
        ])),
    );
    let source = crate::living::damage::DamageSource {
        causing,
        direct: causing,
        ..crate::living::damage::DamageSource::of("minecraft:mob_attack")
    };
    crate::entity::mob::death::die(world, victim, &source);
    [witness, hidden].map(|id| {
        state_of(world, id)
            .gossips
            .value(murderer, GossipType::MajorNegative)
    })
}

#[test]
fn a_villager_that_sees_a_murder_gossips_about_the_player() {
    let mut world = MemoryWorld::new();
    let mut player = crate::world::PlayerFacts::standing(9000, Vec3::new(1.5, 64.0, 2.5));
    player.uuid = 0xabc;
    world.set_players(vec![player]);
    let gossip = gossip_after_a_murder(
        &mut world,
        Some(crate::entity::EntityRef::Player(9000)),
        0xabc,
    );
    assert_eq!(gossip[0], Some(25));
}

#[test]
fn only_a_villager_in_sight_gossips_about_a_murder() {
    let mut world = MemoryWorld::new();
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(1.5, 64.0, 2.5));
    let uuid = world.context().entities.get(zombie).unwrap().base.uuid;
    let causing = Some(crate::entity::EntityRef::Stored(zombie));
    assert_eq!(
        gossip_after_a_murder(&mut world, causing, uuid),
        [Some(25), None],
        "in sight, behind the wall"
    );
}

/// The murderer need not be a player: the gossip names the zombie too.
#[test]
fn a_murder_by_a_mob_is_gossip_too() {
    let mut world = MemoryWorld::new();
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(1.5, 64.0, 2.5));
    let uuid = world.context().entities.get(zombie).unwrap().base.uuid;
    let causing = Some(crate::entity::EntityRef::Stored(zombie));
    assert_eq!(
        gossip_after_a_murder(&mut world, causing, uuid)[0],
        Some(25)
    );
    let mut world = MemoryWorld::new();
    assert_eq!(
        gossip_after_a_murder(&mut world, None, uuid),
        [None, None],
        "an accident"
    );
}

/// A witnessed kill queues the trading witness's price refresh inside the death handling,
/// before the death's own entity event: the application then updates and resends its
/// offers in that order (the packet-order test is on the application side).
#[test]
fn witnessed_kill_refreshes_the_trading_witness_prices() {
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::NearestVisible;
    use crate::entity::events::EntityEvent;

    let mut world = MemoryWorld::new();
    let mut player = crate::world::PlayerFacts::standing(9000, Vec3::new(1.5, 64.0, 2.5));
    player.uuid = 0xabc;
    world.set_players(vec![player]);
    let victim = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let witness = world.add_mob("minecraft:villager", Vec3::new(4.5, 64.0, 0.5));
    state_of_mut(&mut world, witness).trading_player = Some(9000);
    let brain = store_mob_mut(&mut world, victim)
        .ai
        .as_mut()
        .unwrap()
        .brain
        .as_deref_mut()
        .unwrap();
    brain.memories.set(
        crate::entity::ai::brain::memory::MemoryId::NearestVisibleLivingEntities,
        crate::entity::ai::brain::memory::MemoryValue::Visible(NearestVisible::new(vec![
            EntityRef::Stored(witness),
        ])),
    );
    let source = crate::living::damage::DamageSource {
        causing: Some(EntityRef::Player(9000)),
        direct: Some(EntityRef::Player(9000)),
        ..crate::living::damage::DamageSource::of("minecraft:player_attack")
    };
    crate::entity::mob::death::die(&mut world, victim, &source);
    let events = world.context_ref().events.entities.events();
    let refresh = events.iter().position(|event| {
        matches!(
            event,
            EntityEvent::MerchantPrices { merchant, player }
                if *merchant == witness && *player == 9000
        )
    });
    let death = events.iter().position(|event| {
        matches!(
            event,
            EntityEvent::EntityEvent { id, event }
                if *id == victim && *event == crate::entity::mob::death::DEATH_EVENT
        )
    });
    let refresh = refresh.expect("the kill queued the trading witness's price refresh");
    let death = death.expect("the victim's death event");
    assert!(
        refresh < death,
        "the prices refresh in the death handling, before its event (refresh {refresh}, death {death})"
    );
}

/// Only a death gives places back: a discarded villager keeps them, as in vanilla.
#[test]
fn a_discarded_villager_keeps_its_places() {
    let (mut world, id) = villager_with_places("minecraft:overworld", FITTING);
    crate::entity::mob::remove_mob(&mut world, id, crate::entity::RemovalReason::Discarded);
    assert_eq!(taken(&world), [1; 4]);
}

#[test]
fn a_villager_infected_by_a_zombie_gives_its_places_back() {
    let (mut world, id) = villager_with_places("minecraft:overworld", FITTING);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(1.5, 64.0, 0.5));
    let source = crate::living::damage::DamageSource {
        causing: Some(crate::entity::EntityRef::Stored(zombie)),
        direct: Some(crate::entity::EntityRef::Stored(zombie)),
        ..crate::living::damage::DamageSource::of("minecraft:mob_attack")
    };
    crate::entity::mob::death::die(&mut world, id, &source);
    assert!(
        find_species(&world, |s| matches!(s, Species::ZombieVillager(_))).is_some(),
        "hard difficulty always infects"
    );
    assert_eq!(taken(&world), [0; 4]);
}

/// The witch conversion gives the places back only when it goes through.
#[test]
fn a_villager_struck_by_lightning_gives_its_places_back() {
    #[derive(Debug)]
    struct CancelZap;
    impl crate::hooks::GameHooks for CancelZap {
        fn entity_zap(
            &self,
            _scope: crate::hooks::Scope,
            _event: &crate::hooks::EntityZap,
        ) -> crate::hooks::Decision {
            crate::hooks::Decision::Cancel
        }
    }

    for (cancel, left) in [(false, [0; 4]), (true, [1; 4])] {
        let (mut world, id) = villager_with_places("minecraft:overworld", FITTING);
        if cancel {
            world.context().hooks = std::sync::Arc::new(CancelZap);
        }
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        super::thunder_hit(&mut cx, 0);
        assert_eq!(customer(&world, id).is_some(), cancel);
        assert_eq!(taken(&world), left, "cancelled: {cancel}");
    }
}

#[test]
fn m11e_vc_zombie_infects_a_villager() {
    let mut world = MemoryWorld::new();
    world.set_environment(crate::world::Environment {
        difficulty: 3,
        ..crate::world::Environment::default()
    });
    let villager = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(1.5, 64.0, 0.5));
    {
        let state = state_of_mut(&mut world, villager);
        state.data = VillagerData::new(villager_type("swamp"), profession("librarian"), 4);
        state.finalized = true;
        state.xp = 42;
    }
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: zombie,
    };
    let source = crate::living::damage::DamageSource::of("minecraft:mob_attack");
    let drops = super::zombie_killed_entity(&mut cx, villager, &source);
    assert!(!drops, "an infected villager drops nothing");
    assert!(cx.world.context_ref().entities.get(villager).is_none());
    let (_, species) = find_species(cx.world, |s| matches!(s, Species::ZombieVillager(_)))
        .expect("a zombie villager");
    let Species::ZombieVillager(zombie) = species else {
        panic!("a zombie villager")
    };
    assert_eq!(zombie.villager.level, 4);
    assert_eq!(zombie.villager.profession, profession("librarian"));
    assert!(zombie.finalized);
    assert_eq!(zombie.xp, 42);

    // Easy never infects, but the chance roll is still drawn.
    let mut world = MemoryWorld::new();
    world.set_environment(crate::world::Environment {
        difficulty: 1,
        ..crate::world::Environment::default()
    });
    let villager = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(1.5, 64.0, 0.5));
    world.seed_randoms(77, 0, 0);
    let mut expected = JavaRandom::new(77).with_float_double();
    expected.next_double();
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: zombie,
    };
    assert!(super::zombie_killed_entity(&mut cx, villager, &source));
    assert_eq!(
        cx.world.context().entity_random.next_double(),
        expected.next_double()
    );
    assert!(cx.world.context_ref().entities.get(villager).is_some());
}

// =============================================================================================
// Breeding and interaction
// =============================================================================================

#[test]
fn m11e_vc_breed_offspring_type_roll() {
    use crate::entity::mob::breeding::BreedOffspring;

    // A seed whose first nextDouble is in each interval.
    let seed_for = |low: f64, high: f64| {
        (0..10_000)
            .find(|seed| {
                let roll = JavaRandom::new(*seed).next_double();
                roll >= low && roll < high
            })
            .unwrap()
    };
    let own = VillagerData::new(villager_type("savanna"), profession("farmer"), 2);
    let partner = VillagerData::new(villager_type("taiga"), profession("shepherd"), 1);
    let baby_type = |seed: i64| {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
        let partner_id = world.add_mob("minecraft:villager", Vec3::new(2.5, 64.0, 0.5));
        state_of_mut(&mut world, id).data = own;
        state_of_mut(&mut world, partner_id).data = partner;
        world.seed_randoms(seed, 0, 0);
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        let BreedOffspring::Child(child) = super::get_breed_offspring(&mut cx, partner_id) else {
            panic!("a child")
        };
        let EntityKind::Mob(mob) = &child.kind else {
            panic!("a mob")
        };
        let state = super::state(mob).unwrap();
        assert!(state.finalized);
        assert_eq!(state.data.profession, profession("none"));
        state.data.villager_type
    };
    // Below 0.5: the biome (no chunk: badlands, so desert). 0.5..0.75: this parent. Above:
    // the partner.
    assert_eq!(baby_type(seed_for(0.0, 0.5)), villager_type("desert"));
    assert_eq!(baby_type(seed_for(0.5, 0.75)), own.villager_type);
    assert_eq!(baby_type(seed_for(0.75, 1.0)), partner.villager_type);
}

#[test]
fn m11e_vc_interact_gates_the_trade() {
    use crate::interaction::place_context::Hand;
    use crate::interaction::use_on::{InteractionResult, SwingSource};
    use crate::world::PlayerFacts;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let mut facts = PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 1.5));
    facts.hands[0] = ItemId::from_name("minecraft:emerald").unwrap();
    world.add_player(facts);

    // An adult with no offers is unhappy and consumes the interaction.
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        super::interact(&mut cx, 7, Hand::Main),
        InteractionResult::Consume
    );
    assert_eq!(state_of(cx.world, id).unhappy_counter, 40);

    // With offers the trade starts (the screen is ME's).
    state_of_mut(cx.world, id).offers = Some(offers_with_one_recipe());
    assert_eq!(
        super::interact(&mut cx, 7, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(state_of(cx.world, id).trading_player, Some(7));
    // A trading villager passes (the parent interaction handles the rest).
    assert_eq!(
        super::interact(&mut cx, 7, Hand::Main),
        InteractionResult::Pass
    );
}

/// T4: a sleeping villager passes the interaction to the parent (`mobInteract`'s
/// `isSleeping` gate): no trade starts, no unhappy counter.
#[test]
fn m11e_vc_sleeping_villager_cannot_be_traded_with() {
    use crate::interaction::place_context::Hand;
    use crate::interaction::use_on::InteractionResult;
    use crate::world::PlayerFacts;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    store_mob_mut(&mut world, id).mob.sleeping_pos = Some(BlockPos::new(0, 64, 0));
    let mut facts = PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 1.5));
    facts.hands[0] = ItemId::from_name("minecraft:emerald").unwrap();
    world.add_player(facts);
    state_of_mut(&mut world, id).offers = Some(offers_with_one_recipe());
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        super::interact(&mut cx, 7, Hand::Main),
        InteractionResult::Pass
    );
    assert_eq!(state_of(cx.world, id).trading_player, None);
    assert_eq!(state_of(cx.world, id).unhappy_counter, 0);
}

#[test]
fn m11e_vc_baby_refuses_the_trade() {
    use crate::interaction::place_context::Hand;
    use crate::interaction::use_on::{InteractionResult, SwingSource};
    use crate::world::PlayerFacts;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    if let Some(ageable) = store_mob_mut(&mut world, id).mob.ageable.as_mut() {
        ageable.age = -100;
    }
    let mut facts = PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 1.5));
    facts.hands[0] = ItemId::from_name("minecraft:emerald").unwrap();
    world.add_player(facts);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        super::interact(&mut cx, 7, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(state_of(cx.world, id).unhappy_counter, 40);
}

/// T6: a main-hand interaction awards `talked_to_villager` (even with no offers);
/// off hand, baby and sleeping interactions do not.
#[test]
fn m11e_vc_talked_to_villager_statistic() {
    use crate::award::RecordingAwards;
    use crate::interaction::place_context::Hand;
    use crate::world::PlayerFacts;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let mut facts = PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 1.5));
    facts.hands[0] = ItemId::from_name("minecraft:emerald").unwrap();
    world.add_player(facts);
    let awards = RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    let talked = "stat:7:minecraft:talked_to_villager:1".to_owned();
    let log = |awards: &RecordingAwards| awards.log.lock().unwrap().clone();
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    // No offers, main hand: consumed, and the statistic counts.
    let _ = super::interact(&mut cx, 7, Hand::Main);
    assert!(
        log(&awards).contains(&talked),
        "main hand talked: {:?}",
        log(&awards)
    );
    awards.log.lock().unwrap().clear();
    // Off hand: no statistic.
    let _ = super::interact(&mut cx, 7, Hand::Off);
    assert!(!log(&awards).contains(&talked), "off hand stays silent");
    // Sleeping: passes, no statistic.
    store_mob_mut(cx.world, id).mob.sleeping_pos = Some(BlockPos::new(0, 64, 0));
    let _ = super::interact(&mut cx, 7, Hand::Main);
    assert!(!log(&awards).contains(&talked), "sleeping stays silent");
    store_mob_mut(cx.world, id).mob.sleeping_pos = None;
    // Baby: refuses before the award.
    if let Some(ageable) = store_mob_mut(cx.world, id).mob.ageable.as_mut() {
        ageable.age = -100;
    }
    let _ = super::interact(&mut cx, 7, Hand::Main);
    assert!(!log(&awards).contains(&talked), "baby stays silent");
}

#[test]
fn m11e_vc_never_despawns() {
    let villager = Species::for_type(type_of("villager"));
    assert_eq!(
        super::remove_when_far_away(&villager, false, 0),
        Some(false)
    );
    assert_eq!(
        super::remove_when_far_away(&villager, true, 100_000),
        Some(false)
    );
    let cow = Species::for_type(type_of("cow"));
    assert_eq!(super::remove_when_far_away(&cow, false, 0), None);
}

// =============================================================================================
// Oracle-backed checks (the M11e OR digests)
// =============================================================================================

/// The committed M11e mob data digest (the villager `A`/`N`/`S`/`V` lines).
const MOBDATA_DIGEST: &str = include_str!("../../../ai/testdata/m11e_mobdata.digest");
/// The committed M11e gossip digest (the villager `V` exchange and `W` decay lines).
const GOSSIP_DIGEST: &str = include_str!("../../../ai/testdata/m11e_gossip.digest");
/// The committed M11e breeding/curing digest (the villager `B`, `K` and `F` lines).
const BREED_CURE_DIGEST: &str = include_str!("../../../ai/testdata/m11e_breed_cure.digest");
/// The committed M11e spawn digest (the villager `R` lines).
const SPAWN_DIGEST: &str = include_str!("../../../ai/testdata/m11e_spawn.digest");

/// The keys of a committed digest: comments and blank lines dropped, the last field (the
/// hash) cut off.
fn digest_keys(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#') && !line.trim().is_empty())
        .filter_map(|line| line.rsplit_once(' ').map(|(key, _hash)| key))
        .collect()
}

#[test]
fn m11e_vc_oracle_mobdata_covers_every_villager_case() {
    let keys = digest_keys(MOBDATA_DIGEST);
    for key in [
        "A villager",
        "N villager",
        "S villager easy 0",
        "S villager hard 5",
    ] {
        assert!(keys.contains(&key), "{key}");
    }
    // Every profession x level x difficulty x seed of the villager data capture.
    let registry = plank_data::registry::static_registry(PROFESSIONS).unwrap();
    let mut checked = 0;
    for name in registry.entries.iter().map(|entry| {
        let entry: &str = entry;
        entry.strip_prefix("minecraft:").unwrap_or(entry)
    }) {
        for level in 1..=5 {
            for difficulty in ["easy", "normal", "hard"] {
                for seed in 0..4 {
                    let key = format!("V {name} {level} {difficulty} {seed}");
                    assert!(keys.contains(&key.as_str()), "{key}");
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 900);
    // The villager's own S cases: three difficulties, six seeds.
    let s_lines = keys
        .iter()
        .filter(|key| key.starts_with("S villager "))
        .count();
    assert_eq!(s_lines, 18);
}

#[test]
fn m11e_vc_oracle_spawn_covers_the_villager() {
    // The villager spawns at two fixture positions, four seeds each.
    let keys = digest_keys(SPAWN_DIGEST);
    for seed in 0..8 {
        let key = format!("R m11e_spawn {} villager {seed}", seed / 4);
        assert!(keys.contains(&key.as_str()), "{key}");
    }
}

#[test]
fn m11e_vc_oracle_gossip_clock_boundaries() {
    // The W lines of the M11e gossip capture: maybeDecayGossip's clock at the 24000
    // boundary. Each row is (game time, clock before, clock after).
    for (game_time, before, after) in [
        (0i64, 0i64, 0i64),
        (23_999, 0, 23_999),
        (24_000, 23_999, 23_999),
        (47_999, 23_999, 47_999),
        (48_000, 47_999, 47_999),
    ] {
        let mut state = VillagerState {
            last_gossip_decay: before,
            ..VillagerState::default()
        };
        state.maybe_decay_gossip(game_time);
        assert_eq!(state.last_gossip_decay, after, "gameTime={game_time}");
    }
    // The six exchange timestamps of the capture exist in the digest.
    let keys = digest_keys(GOSSIP_DIGEST);
    for timestamp in [0, 1199, 1200, 2400, 3599, 3600] {
        let prefix = format!("V timestamp={timestamp} ");
        assert!(keys.iter().any(|key| key.starts_with(&prefix)), "{prefix}");
    }
}

#[test]
fn m11e_vc_oracle_breed_and_food_boundaries() {
    // The K lines: with an empty inventory canBreed needs 12 food points.
    for food in 0..=14 {
        let state = VillagerState {
            food_level: food,
            ..VillagerState::default()
        };
        assert_eq!(state.can_breed(false, 0), food >= 12, "food={food}");
        assert!(state.wants_more_food(), "food={food}");
    }
    // bread 3 x 4 points (and carrot 5 x 1) are enough.
    let mut state = VillagerState::default();
    state.inventory.add_item(stack("minecraft:bread", 3));
    assert!(state.can_breed(false, 0));
    state.inventory.add_item(stack("minecraft:carrot", 5));
    assert!(state.can_breed(false, 0));
    state.food_level = 11;
    assert!(state.can_breed(false, 0));
    assert!(!state.can_breed(false, -1), "a baby cannot breed");
    assert!(!state.can_breed(true, 0), "a sleeping villager cannot");
    // The digest holds the 16 offspring cases, all the source's type (its roll range).
    let keys = digest_keys(BREED_CURE_DIGEST);
    for seed in 0..16 {
        let key = format!("B seed={seed} child=type=desert#1");
        assert!(keys.contains(&key.as_str()), "{key}");
    }
}

#[test]
fn m11e_vc_oracle_finalize_fingerprints() {
    use crate::entity::mob::spawn::{self, SpawnGroupData};
    use crate::hooks::SpawnReason;
    use crate::loot::random::RandomSource;

    // The S villager / V lines of the M11e mob data capture: the level random's next long
    // after finalize, then the entity random's. They depend only on the seed (the profession
    // and level set before a V finalize draw nothing).
    let cases: [(i64, u64, u64); 4] = [
        (0, 0x4f1d_f039_8ce9_70b7, 0xb5ce_adaf_3f35_da2f),
        (1, 0x0946_b8f0_552c_f1e5, 0xb5c8_cec1_8415_25cf),
        (2, 0xdacc_5ecc_fc62_6e5c, 0xb5da_6b88_b577_42ef),
        (3, 0x94f5_2783_c4a5_ef8a, 0xb5d4_8c9b_fa56_8e8f),
    ];
    for (seed, expected_level, expected_entity) in cases {
        for profession_name in ["minecraft:none", "minecraft:farmer"] {
            let mut world = MemoryWorld::new();
            let type_id = type_of("villager");
            let mut entity = spawn::create(&mut world, type_id, Vec3::new(0.5, 64.0, 0.5));
            if let EntityKind::Mob(mob) = &mut entity.kind
                && let Some(state) = super::state_mut(mob)
            {
                state.data.profession = profession(profession_name);
                state.data.level = 3;
            }
            world.seed_randoms(seed + 1000, seed, 0);
            spawn::finalize_spawn(
                &mut world,
                &mut entity,
                SpawnReason::Natural,
                &mut SpawnGroupData::default(),
            );
            assert_eq!(
                world.context().random.next_long().cast_unsigned(),
                expected_level,
                "seed {seed} level"
            );
            assert_eq!(
                world.context().entity_random.next_long().cast_unsigned(),
                expected_entity,
                "seed {seed} entity"
            );
        }
    }
}

// =============================================================================================
// The full record and its tick
// =============================================================================================

/// A stored villager entity compound: the common keys, every kind key and one unknown key.
fn villager_entity_nbt() -> Compound {
    let mut villager_data = Compound::new();
    villager_data.insert("type", Tag::String("minecraft:taiga".into()));
    villager_data.insert("profession", Tag::String("minecraft:mason".into()));
    villager_data.insert("level", 3);
    Compound::new()
        .with("id", Tag::String("minecraft:villager".into()))
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        )
        .with("UUID", Tag::IntArray(vec![0, 0, 0, 7]))
        .with(
            "Inventory",
            Tag::List(vec![stack_tag(&stack("minecraft:bread", 3))]),
        )
        .with("VillagerData", Tag::Compound(villager_data))
        .with("VillagerDataFinalized", true)
        .with("FoodLevel", 4i8)
        .with("Gossips", Tag::List(Vec::new()))
        .with("Xp", 42)
        .with("LastRestock", 1234i64)
        .with("LastGossipDecay", 5678i64)
        .with("RestocksToday", 2)
        .with("PluginCustomKey", Tag::String("kept".into()))
}

#[test]
fn m11e_vc_entity_nbt_round_trips() {
    let stored = villager_entity_nbt();
    let mut e = JavaRandom::new(0);
    let crate::entity::nbt::Decoded::Record(record) =
        crate::entity::nbt::decode_with(&stored, &mut e)
    else {
        panic!("the villager decodes into a record")
    };
    let EntityKind::Mob(mob) = &record.kind else {
        panic!("a mob")
    };
    let state = super::state(mob).unwrap();
    assert_eq!(state.data.level, 3);
    assert_eq!(state.xp, 42);
    assert_eq!(
        record.base.unknown.get("PluginCustomKey"),
        Some(&Tag::String("kept".into()))
    );

    let encoded = crate::entity::nbt::encode(&record).unwrap();
    for key in super::KEYS {
        assert_eq!(encoded.get(key), stored.get(key), "{key}");
    }
    assert_eq!(
        encoded.get("PluginCustomKey"),
        stored.get("PluginCustomKey")
    );
}

#[test]
fn m11e_vc_tick_decays_the_unhappy_counter() {
    use crate::entity::data::{DataValue, index};

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    world.set_game_time(500);
    state_of_mut(&mut world, id).unhappy_counter = 2;
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    super::post_tick(&mut cx);
    assert_eq!(state_of(cx.world, id).unhappy_counter, 1);
    assert_eq!(state_of(cx.world, id).last_gossip_decay, 500);
    let slot = index(type_of("villager"), "DATA_UNHAPPY_COUNTER").unwrap();
    assert_eq!(
        cx.world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(slot),
        Some(&DataValue::Int(1))
    );
    super::post_tick(&mut cx);
    assert_eq!(state_of(cx.world, id).unhappy_counter, 0);
}

#[test]
fn villager_data_change_is_sent_by_the_tick() {
    use crate::entity::data::{DataValue, index};

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let slot = index(type_of("villager"), "DATA_VILLAGER_DATA").unwrap();
    let mut players = NoPlayers;
    let farmer = VillagerData::default().with_profession(profession("farmer"));
    for data in [farmer, VillagerData::default()] {
        state_of_mut(&mut world, id).set_data(data);
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        super::post_tick(&mut cx);
        let packed = cx
            .world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .data
            .pack_dirty();
        assert!(
            packed.contains(&(slot, DataValue::Encoded(data.encode()))),
            "{data:?} sent: {packed:?}"
        );
    }
}

/// Without offers the off hand consumes the interaction but does not make the villager unhappy.
#[test]
fn an_off_hand_click_without_offers_consumes_silently() {
    use crate::interaction::place_context::Hand;
    use crate::interaction::use_on::InteractionResult;
    use crate::world::PlayerFacts;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let mut facts = PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 1.5));
    facts.hands[1] = ItemId::from_name("minecraft:emerald").unwrap();
    world.add_player(facts);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        super::interact(&mut cx, 7, Hand::Off),
        InteractionResult::Consume
    );
    assert_eq!(state_of(cx.world, id).unhappy_counter, 0);
}

/// A sleeping villager has no ambient sound; its timer rolls on and no pitch is drawn.
#[test]
fn a_sleeping_villager_has_no_ambient_sound() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => {
            mob.mob.sleeping_pos = Some(plank_types::BlockPos::new(0, 64, 0));
        }
        _ => panic!("not a mob"),
    }
    world.context().entity_random.set_seed(42);
    let mut reference = crate::util::java_random::JavaRandom::new(42);
    let hits = (0..400)
        .filter(|_| {
            reference.next_int(1000);
            crate::entity::mob::sounds::tick_ambient(&mut world, id)
        })
        .count();
    assert!(hits > 0);
    assert!(
        !world
            .context()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(event, crate::entity::events::EntityEvent::Sound { .. }))
    );
    assert_eq!(
        world.context().entity_random.next_int_unbounded(),
        reference.next_int_unbounded()
    );
}
