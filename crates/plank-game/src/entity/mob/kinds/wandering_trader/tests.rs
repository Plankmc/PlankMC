//! WT's focused tests (`m11e_wt_*`): the trader codec and synched values, the spawn
//! finalize and rules, the goals (registration, use-item, trade, wander), the despawn, the
//! interaction and the sounds.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::nbt::Decoded;
use crate::interaction::use_on::SwingSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn trader_type() -> i32 {
    crate::entity::types::type_id("minecraft:wandering_trader").unwrap()
}

fn stone() -> u16 {
    plank_data::blocks::default_state("minecraft:stone").unwrap()
}

fn mob_of(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn trader_of(world: &MemoryWorld, id: i32) -> &TraderState {
    match &mob_of(world, id).species {
        Species::WanderingTrader(state) => state,
        _ => panic!("not a wandering trader"),
    }
}

fn trader_mut(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut TraderState)) {
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::WanderingTrader(state) = &mut mob.species
    {
        f(state);
    }
}

fn offers_with_one_recipe() -> MerchantOffers {
    let offers = Compound::new().with(
        "Recipes",
        Tag::List(vec![Tag::Compound(Compound::new().with("xp", 2))]),
    );
    MerchantOffers::from_nbt(&Compound::new().with("Offers", Tag::Compound(offers))).unwrap()
}

#[test]
fn m11e_wt_codec_round_trips() {
    let data = TraderState {
        despawn_delay: 1200,
        wander_target: Some(BlockPos::new(10, 64, -5)),
        unhappy_counter: 7,
        trading_player: Some(3),
        can_drink_milk: false,
        ..TraderState::default()
    };
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("DespawnDelay"), Some(&Tag::Int(1200)));
    assert_eq!(
        out.get("wander_target"),
        Some(&Tag::IntArray(vec![10, 64, -5]))
    );
    let mut back = TraderState::default();
    back.load(&out);
    assert_eq!(back.despawn_delay, 1200);
    assert_eq!(back.wander_target, Some(BlockPos::new(10, 64, -5)));
    // The trading player, the unhappy counter and the drink flags are not saved.
    assert_eq!(back.trading_player, None);
    assert_eq!(back.unhappy_counter, 0);
    assert!(back.can_drink_milk);

    // Missing keys keep the defaults; unknown keys stay out of the typed view.
    let mut back = TraderState::default();
    back.load(&Compound::new().with("Unknown", Tag::Int(1)));
    assert_eq!(back, TraderState::default());
}

#[test]
fn m11e_wt_on_disk_decodes_through_the_runtime_codec() {
    let stored = Compound::new()
        .with("id", Tag::String("minecraft:wandering_trader".into()))
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        )
        .with("DespawnDelay", 1200)
        .with("wander_target", Tag::IntArray(vec![10, 64, -5]))
        .with("PluginCustomKey", Tag::Long(9));
    match crate::entity::nbt::decode(&stored) {
        Decoded::Record(entity) => {
            let EntityKind::Mob(mob) = &entity.kind else {
                panic!("not a mob")
            };
            let Species::WanderingTrader(state) = &mob.species else {
                panic!("not a wandering trader")
            };
            assert_eq!(state.despawn_delay, 1200);
            assert_eq!(state.wander_target, Some(BlockPos::new(10, 64, -5)));
        }
        Decoded::Opaque(_) => panic!("the trader has a runtime codec"),
    }
}

#[test]
fn m11e_wt_sync_writes_the_unhappy_counter() {
    let type_id = trader_type();
    let slot = index(type_id, "DATA_UNHAPPY_COUNTER").unwrap();
    let mut synched = SynchedData::default();
    sync_data(
        type_id,
        &TraderState {
            unhappy_counter: 3,
            ..TraderState::default()
        },
        &mut synched,
    );
    assert_eq!(synched.get(slot), Some(&DataValue::Int(3)));
    sync_data(type_id, &TraderState::default(), &mut synched);
    assert_eq!(synched.get(slot), None, "the default resets the slot");
}

#[test]
fn m11e_wt_finalize_never_spawns_a_baby() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(7, 1234, 9);
    let mut trader = spawn::create(&mut world, trader_type(), AT);
    let mut group = SpawnGroupData::default();
    let mut expected = world.context_ref().random.clone();
    // No baby roll (the group never spawns babies), then Mob's part: the follow range
    // triangle and the left-handed float.
    expected.triangle(0.0, 0.114_850_000_000_000_01);
    expected.next_float();
    spawn::finalize_spawn(&mut world, &mut trader, SpawnReason::Natural, &mut group);
    assert_eq!(
        world.context().random.next_int_bounded(1000),
        expected.next_int_bounded(1000),
        "the level random is exactly where the draws leave it"
    );
    assert!(
        !group.ageable.unwrap().should_spawn_baby,
        "the group data is the trader's false one"
    );
}

#[test]
fn m11e_wt_spawn_rules_need_a_floor() {
    let mut world = MemoryWorld::new();
    let species = Species::for_type(trader_type());
    let pos = BlockPos::new(0, 64, 0);
    let mut l = LegacyRandom::new(1);
    assert!(!crate::entity::mob::kinds::check_spawn_rules(
        &species,
        &world,
        trader_type(),
        SpawnReason::Natural,
        pos,
        &mut l,
    ));
    world.put(BlockPos::new(0, 63, 0), stone());
    assert!(crate::entity::mob::kinds::check_spawn_rules(
        &species,
        &world,
        trader_type(),
        SpawnReason::Natural,
        pos,
        &mut l,
    ));
    // A spawner reason skips the floor test.
    let air = MemoryWorld::new();
    assert!(crate::entity::mob::kinds::check_spawn_rules(
        &species,
        &air,
        trader_type(),
        SpawnReason::Spawner,
        pos,
        &mut l,
    ));
}

#[test]
fn m11e_wt_never_despawns_by_distance() {
    let species = Species::for_type(trader_type());
    assert_eq!(
        crate::entity::mob::kinds::remove_when_far_away(&species, false, 0),
        Some(false)
    );
}

#[test]
fn m11e_wt_goals_are_registered_in_source_order() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:wandering_trader", AT);
    let ai = mob_of(&world, id).ai.as_ref().unwrap();
    let entries: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|goal| (goal.priority, goal.goal.java_name()))
        .collect();
    assert_eq!(
        entries,
        vec![
            (0, "FloatGoal"),
            (0, "UseItemGoal"),
            (0, "UseItemGoal"),
            (1, "TradeWithPlayerGoal"),
            (1, "AvoidEntityGoal"),
            (1, "AvoidEntityGoal"),
            (1, "AvoidEntityGoal"),
            (1, "AvoidEntityGoal"),
            (1, "AvoidEntityGoal"),
            (1, "AvoidEntityGoal"),
            (1, "AvoidEntityGoal"),
            (1, "PanicGoal"),
            (1, "LookAtTradingPlayerGoal"),
            (2, "WanderingTrader$WanderToPositionGoal"),
            (4, "MoveTowardsRestrictionGoal"),
            (8, "WaterAvoidingRandomStrollGoal"),
            (9, "InteractGoal"),
            (10, "LookAtPlayerGoal"),
        ]
    );
}

#[test]
fn m11e_wt_use_item_gates_on_daylight_and_invisibility() {
    use crate::world::Environment;

    let mut h = Harness::new("minecraft:wandering_trader", AT);
    let mut potion = UseItem::invisibility_potion();
    h.world.set_environment(Environment {
        sky_darken: 0,
        ..Environment::default()
    });
    h.run(|cx| assert!(!potion.can_use(cx), "bright outside"));
    h.world.set_environment(Environment {
        sky_darken: 7,
        ..Environment::default()
    });
    h.run(|cx| assert!(potion.can_use(cx), "dark outside"));
    // Paper's canDrinkPotion flag gates it.
    trader_mut(&mut h.world, h.id, |state| state.can_drink_potion = false);
    h.run(|cx| assert!(!potion.can_use(cx)));
    trader_mut(&mut h.world, h.id, |state| state.can_drink_potion = true);
    h.run(|cx| potion.start(cx));
    let mob = mob_of(&h.world, h.id);
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Mainhand).item().name(),
        "minecraft:potion"
    );
    assert!(mob.living.use_state.is_using());
    // The stop clears the hand and draws exactly one float for the finish pitch.
    let mut expected = h.world.context_ref().entity_random.clone();
    h.run(|cx| potion.stop(cx));
    assert!(
        mob_of(&h.world, h.id)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .is_empty()
    );
    let _pitch = expected.next_float();
    assert_eq!(
        h.world.context().entity_random.next_float(),
        expected.next_float()
    );

    // The milk goal only drinks while invisible; it uses the milk bucket.
    let mut milk = UseItem::milk();
    h.run(|cx| assert!(!milk.can_use(cx), "not invisible"));
    h.run(|cx| milk.start(cx));
    assert_eq!(
        mob_of(&h.world, h.id)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .item()
            .name(),
        "minecraft:milk_bucket"
    );
}

#[test]
fn m11e_wt_trade_goal_needs_a_nearby_customer() {
    let mut h = Harness::new("minecraft:wandering_trader", AT);
    h.world
        .add_player(crate::world::PlayerFacts::standing(1, AT));
    if let Some(entity) = h.world.context().entities.get_mut(h.id) {
        entity.base.on_ground = true;
    }
    let mut goal = TradeWithPlayer;
    h.run(|cx| assert!(!goal.can_use(cx), "nobody trades yet"));
    trader_mut(&mut h.world, h.id, |state| state.trading_player = Some(1));
    h.run(|cx| assert!(goal.can_use(cx), "the customer is in reach"));
    h.world
        .set_players(vec![crate::world::PlayerFacts::standing(
            1,
            Vec3::new(40.0, 64.0, 40.0),
        )]);
    h.run(|cx| assert!(!goal.can_use(cx), "the customer left the reach"));
    h.run(|cx| goal.stop(cx));
    assert_eq!(trader_of(&h.world, h.id).trading_player, None);
}

#[test]
fn m11e_wt_wander_goal_follows_and_clears_the_target() {
    let mut h = Harness::new("minecraft:wandering_trader", AT);
    trader_mut(&mut h.world, h.id, |state| {
        state.wander_target = Some(BlockPos::new(0, 64, 8));
    });
    let mut goal = WanderToPosition {
        stop_distance: 2.0,
        speed: 0.35,
    };
    h.run(|cx| assert!(goal.can_use(cx)));
    // Navigation done and the target within 10: straight to its block coordinates.
    h.nav.done = true;
    h.run(|cx| goal.tick(cx));
    assert_eq!(
        h.nav.requests,
        vec![crate::entity::ai::NavRequest::MoveToPos {
            x: 0.0,
            y: 64.0,
            z: 8.0,
            speed: 0.35
        }]
    );
    h.run(|cx| goal.stop(cx));
    assert_eq!(trader_of(&h.world, h.id).wander_target, None);
}

#[test]
fn m11e_wt_despawn_counts_down_and_discards() {
    let mut h = Harness::new("minecraft:wandering_trader", AT);
    trader_mut(&mut h.world, h.id, |state| state.despawn_delay = 2);
    h.mob(super::maybe_despawn);
    assert_eq!(trader_of(&h.world, h.id).despawn_delay, 1);
    h.mob(super::maybe_despawn);
    assert!(h.world.context_ref().entities.get(h.id).is_none());
}

#[test]
fn m11e_wt_a_customer_pauses_the_despawn() {
    let mut h = Harness::new("minecraft:wandering_trader", AT);
    trader_mut(&mut h.world, h.id, |state| {
        state.despawn_delay = 5;
        state.trading_player = Some(1);
    });
    h.mob(super::maybe_despawn);
    assert_eq!(trader_of(&h.world, h.id).despawn_delay, 5);
}

#[test]
fn m11e_wt_interact_opens_trade_only_with_offers() {
    let mut h = Harness::new("minecraft:wandering_trader", AT);
    h.world
        .add_player(crate::world::PlayerFacts::standing(1, AT));
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, 1, Hand::Main));
    assert_eq!(result, InteractionResult::Consume, "no offers yet");
    trader_mut(&mut h.world, h.id, |state| {
        state.offers = Some(offers_with_one_recipe());
    });
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, 1, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(trader_of(&h.world, h.id).trading_player, Some(1));

    // Another spawn egg is no special item: the trade still opens.
    trader_mut(&mut h.world, h.id, |state| state.trading_player = None);
    let mut facts = crate::world::PlayerFacts::standing(1, AT);
    facts.hands[0] = plank_items::ItemId::from_name("minecraft:zombie_spawn_egg").unwrap();
    h.world.set_players(vec![facts]);
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, 1, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(trader_of(&h.world, h.id).trading_player, Some(1));

    // The villager spawn egg falls through to the ageable interaction, which does not trade.
    trader_mut(&mut h.world, h.id, |state| state.trading_player = None);
    facts.hands[0] = plank_items::ItemId::from_name("minecraft:villager_spawn_egg").unwrap();
    h.world.set_players(vec![facts]);
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, 1, Hand::Main));
    assert_ne!(result, InteractionResult::Success(SwingSource::Server));
    assert_eq!(trader_of(&h.world, h.id).trading_player, None);
}

/// T6: the wandering trader awards `talked_to_villager` on a main-hand interaction
/// (even with no offers), never on the off hand.
#[test]
fn m11e_wt_talked_to_villager_statistic() {
    use crate::award::RecordingAwards;

    let mut h = Harness::new("minecraft:wandering_trader", AT);
    h.world
        .add_player(crate::world::PlayerFacts::standing(1, AT));
    let awards = RecordingAwards::default();
    h.world.context().award = Box::new(awards.clone());
    let talked = "stat:1:minecraft:talked_to_villager:1".to_owned();
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, 1, Hand::Main));
    assert_eq!(result, InteractionResult::Consume, "no offers yet");
    assert!(
        awards.log.lock().unwrap().contains(&talked),
        "main hand talked: {:?}",
        awards.log.lock().unwrap()
    );
    awards.log.lock().unwrap().clear();
    let _result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, 1, Hand::Off));
    assert!(
        !awards.log.lock().unwrap().contains(&talked),
        "off hand stays silent"
    );
}

#[test]
fn m11e_wt_sounds_switch_on_trading() {
    use crate::entity::mob::sounds::sound_id;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:wandering_trader", AT);
    let set = crate::entity::mob::kinds::sounds(mob_of(&world, id), trader_type());
    assert_eq!(
        set.ambient,
        sound_id("minecraft:entity.wandering_trader.ambient")
    );
    assert_eq!(set.hurt, sound_id("minecraft:entity.wandering_trader.hurt"));
    assert_eq!(
        set.death,
        sound_id("minecraft:entity.wandering_trader.death")
    );
    trader_mut(&mut world, id, |state| state.trading_player = Some(1));
    let set = crate::entity::mob::kinds::sounds(mob_of(&world, id), trader_type());
    assert_eq!(
        set.ambient,
        sound_id("minecraft:entity.wandering_trader.trade")
    );
}

#[test]
fn m11e_wt_removal_clears_the_customer() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:wandering_trader", AT);
    trader_mut(&mut world, id, |state| state.trading_player = Some(1));
    let removed = crate::entity::mob::remove_mob(&mut world, id, RemovalReason::Discarded).unwrap();
    let EntityKind::Mob(mob) = &removed.kind else {
        panic!("not a mob")
    };
    let Species::WanderingTrader(state) = &mob.species else {
        panic!("not a wandering trader")
    };
    assert_eq!(state.trading_player, None);
}

#[test]
fn structure_gm32_use_item_without_a_finish_sound_draws_nothing() {
    let mut h = Harness::new("minecraft:wandering_trader", AT);
    let mut silent = UseItem::milk();
    silent.finish_sound = None;
    h.run(|cx| silent.start(cx));
    let mut expected = h.world.context_ref().entity_random.clone();
    h.run(|cx| silent.stop(cx));
    assert!(
        mob_of(&h.world, h.id)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .is_empty()
    );
    assert_eq!(
        h.world.context().entity_random.next_long(),
        expected.next_long()
    );
}
