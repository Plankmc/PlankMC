//! AL's allay tests: the record codec, the synched flags, the listener, the jukebox
//! dancing, duplication, the item hand-over, the pickup rule, the flying controls and the
//! `mobdata_d` / `spawn_d` / `trace_d` oracle lines.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    reason = "test data"
)]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::mob::MobCtx;
use crate::entity::mob::species::Species;
use crate::entity::mob::state::AiNote;
use crate::entity::mob::tests::{a_line, digest, spawn_line};
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// A level position for the harness.
const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn harness() -> Harness {
    Harness::new("minecraft:allay", AT)
}

fn allay_type() -> i32 {
    crate::entity::types::type_id("minecraft:allay").unwrap()
}

fn stack(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

fn allay_data(world: &MemoryWorld, id: i32) -> AllayData {
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    match &mob.species {
        Species::Allay(data) => data.clone(),
        _ => panic!("not an allay"),
    }
}

fn inbox(world: &MemoryWorld, id: i32) -> Vec<AiNote> {
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    mob.mob.ai_inbox.clone()
}

fn main_hand(world: &MemoryWorld, id: i32) -> ItemStack {
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    mob.mob.equipment.get(EquipmentSlot::Mainhand).clone()
}

fn player_facts(id: i32, feet: Vec3, hand: ItemId) -> crate::world::PlayerFacts {
    let mut facts = crate::world::PlayerFacts::standing(id, feet);
    facts.hands[0] = hand;
    facts
}

// =============================================================================================
// Record codec and synched values
// =============================================================================================

#[test]
fn m11d_al_nbt_round_trips_the_vanilla_keys() {
    let mut data = AllayData {
        inventory: Some(stack("minecraft:stone", 3)),
        listener: ListenerData {
            current: Some(VibrationInfo {
                game_event: "minecraft:note_block_play".to_owned(),
                distance: 4.5,
                pos: Vec3::new(1.0, 2.0, 3.0),
                source: Some(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10),
                projectile_owner: None,
            }),
            selector_event: Some(VibrationInfo {
                game_event: "minecraft:note_block_play".to_owned(),
                distance: 2.0,
                pos: Vec3::new(4.0, 5.0, 6.0),
                source: None,
                projectile_owner: Some(7),
            }),
            selector_tick: 42,
            event_delay: 3,
        },
        ..AllayData::default()
    };
    data.set_duplication_cooldown(1234);
    let mut out = Compound::new();
    data.save(&mut out);
    let mut loaded = AllayData::default();
    loaded.load(&out);
    assert_eq!(loaded.inventory, data.inventory);
    assert_eq!(loaded.duplication_cooldown, 1234);
    assert!(!loaded.can_duplicate, "a cooldown means no duplication");
    assert_eq!(loaded.listener, data.listener);
}

#[test]
fn m11d_al_nbt_defaults() {
    let mut out = Compound::new();
    AllayData::default().save(&mut out);
    assert_eq!(out.get("Inventory"), Some(&Tag::List(Vec::new())));
    assert_eq!(out.long("DuplicationCooldown"), Some(0));
    let listener = out.compound("listener").unwrap();
    assert_eq!(listener.int("event_delay"), Some(0));
    assert_eq!(
        listener.compound("selector").unwrap().long("tick"),
        Some(-1)
    );
    assert_eq!(listener.get("event"), None, "no current vibration");
    let mut loaded = AllayData::default();
    loaded.load(&Compound::new());
    assert_eq!(loaded.listener, ListenerData::default());
    assert_eq!(loaded.inventory, None);
    assert!(loaded.can_duplicate);
}

#[test]
fn m11d_al_syncs_dancing_and_can_duplicate() {
    let type_id = allay_type();
    let mut synched = crate::entity::data::SynchedData::default();
    let mut data = AllayData::default();
    sync_data(type_id, &data, &mut synched);
    assert_eq!(synched.get(index(type_id, "DATA_DANCING").unwrap()), None);
    assert_eq!(
        synched.get(index(type_id, "DATA_CAN_DUPLICATE").unwrap()),
        None,
        "true is the default"
    );
    data.dancing = true;
    data.set_duplication_cooldown(6000);
    sync_data(type_id, &data, &mut synched);
    assert_eq!(
        synched.get(index(type_id, "DATA_DANCING").unwrap()),
        Some(&DataValue::Boolean(true))
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_CAN_DUPLICATE").unwrap()),
        Some(&DataValue::Boolean(false))
    );
}

// =============================================================================================
// Brain
// =============================================================================================

#[test]
fn m11d_al_brain_spec_matches_the_oracle_shape() {
    use crate::entity::ai::brain::activity::Activity;
    use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
    use crate::entity::ai::brain::memory::MemoryId;
    use crate::entity::ai::brain::sensor::SensorKind;

    let spec = super::ai::brain_spec(allay_type());
    assert_eq!(
        spec.sensors,
        [
            SensorKind::NearestLivingEntities,
            SensorKind::NearestPlayers,
            SensorKind::HurtBy,
            SensorKind::NearestItems,
        ]
    );
    assert_eq!(
        spec.activities
            .iter()
            .map(|activity| activity.activity)
            .collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle]
    );
    // `shuffles=1`: the idle RunOne.
    let gates = spec
        .activities
        .iter()
        .flat_map(|activity| activity.behaviors.iter())
        .filter(|(_, node)| matches!(node, BehaviorNode::Gate(_)))
        .count();
    assert_eq!(gates, 1);
    let idle = spec
        .activities
        .iter()
        .find(|activity| activity.activity == Activity::Idle)
        .unwrap();
    let names: Vec<(i32, &str)> = idle
        .behaviors
        .iter()
        .map(|(priority, node)| {
            let name = match node {
                BehaviorNode::OneShot(OneShotKind::GoToWantedItem(_)) => "GoToWantedItem",
                BehaviorNode::Leaf(leaf) => leaf.behavior.java_name(),
                BehaviorNode::OneShot(shot) => shot.java_name(),
                _ => "Gate",
            };
            (*priority, name)
        })
        .collect();
    assert_eq!(
        names,
        [
            (0, "GoToWantedItem"),
            (1, "GoAndGiveItemsToTarget"),
            (2, "StayCloseToTarget"),
            (3, "SetEntityLookTargetSometimes"),
            (4, "Gate"),
        ]
    );
    let mut ai = crate::entity::ai::MobAi::default();
    super::ai::register_goals(&mut ai, allay_type());
    let brain = ai.brain.as_deref().unwrap();
    for memory in [
        MemoryId::LikedPlayer,
        MemoryId::LikedNoteblockPosition,
        MemoryId::LikedNoteblockCooldownTicks,
        MemoryId::ItemPickupCooldownTicks,
        MemoryId::NearestVisibleWantedItem,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ] {
        assert!(brain.memories.is_registered(memory), "{memory:?}");
    }
    assert_eq!(
        brain.active().collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle]
    );
}

/// The sensor delays the oracle's `H` lines show for the allay cases, from their `sseed`
/// (the delays are drawn in sensor list order with scan rate 20).
#[test]
fn m11d_al_sensor_delays_match_the_oracle() {
    use crate::entity::ai::brain::Brain;
    use crate::util::java_random::JavaRandom;

    let delays = |sseed: i64| {
        let mut brain = Brain::new(
            &super::ai::brain_spec(allay_type()),
            &mut JavaRandom::new(0),
        );
        brain.delay_sensors(&mut JavaRandom::new(sseed));
        brain
            .sensors()
            .iter()
            .map(|sensor| sensor.time_to_tick)
            .collect::<Vec<_>>()
    };
    assert_eq!(delays(223), [17, 1, 0, 14], "dt_brain allay 0");
    assert_eq!(delays(323), [8, 4, 0, 1], "dt_brain allay 6 canuse");
}

// =============================================================================================
// Listener, dancing and duplication
// =============================================================================================

#[test]
fn m11d_al_hears_a_note_block_and_schedules_it() {
    use crate::entity::players::NoPlayers;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:allay", Vec3::new(8.5, 64.0, 8.5));
    world.set_game_time(100);
    let note = BlockPos::new(10, 64, 8);
    on_note_block_play(&mut world, note);
    let data = allay_data(&world, id);
    let candidate = data.listener.selector_event.clone().expect("scheduled");
    assert_eq!(candidate.game_event, "minecraft:note_block_play");
    assert_eq!(data.listener.selector_tick, 100);
    // The delivery after the travel time (distance 2, floor 2 ticks, chosen when the
    // selector's tick is in the past).
    let mut memories = Memories::default();
    memories.register(MemoryId::LikedNoteblockPosition);
    memories.register(MemoryId::LikedNoteblockCooldownTicks);
    for time in 101..=106 {
        world.set_game_time(time);
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        tick_listener(&mut cx, Some(&mut memories));
    }
    assert_eq!(allay_data(&world, id).listener.current, None, "delivered");
    assert!(matches!(
        memories.get(MemoryId::LikedNoteblockPosition),
        Some(MemoryValue::GlobalPos { pos, .. }) if *pos == note
    ));
    assert_eq!(
        memories.int(MemoryId::LikedNoteblockCooldownTicks),
        Some(600)
    );
}

/// `AllayAi.throwItem`: throwing at the liked player's deposit position fires the
/// allay-drop trigger for that player, with the thrown item and the block below the
/// target (the note block).
#[test]
fn throwing_at_a_liked_noteblock_awards_the_allay_drop_trigger() {
    let mut h = harness();
    let awards = crate::award::RecordingAwards::default();
    h.world.context().award = Box::new(awards.clone());
    let note = BlockPos::new(2, 64, 0);
    h.world.put(
        note,
        plank_data::blocks::default_state("minecraft:note_block").unwrap(),
    );
    let uuid: u128 = 0xa11a7;
    let mut facts = crate::world::PlayerFacts::standing(7, Vec3::new(2.5, 64.0, 0.5));
    facts.uuid = uuid;
    h.world.add_player(facts);
    if let Some(entity) = h.world.context().entities.get_mut(h.id)
        && let EntityKind::Mob(mob) = &mut entity.kind
        && let Species::Allay(data) = &mut mob.species
    {
        data.inventory = Some(stack("minecraft:cake", 1));
    }
    let mut memories = Memories::default();
    memories.register(MemoryId::LikedPlayer);
    memories.set(MemoryId::LikedPlayer, MemoryValue::Uuid(uuid));
    let at = Vec3::new(2.5, 65.5, 0.5);
    h.run(|cx| super::ai::throw_item(cx, &memories, at));
    let recorded = awards.facts.lock().unwrap().clone();
    assert!(
        recorded.iter().any(|(player, trigger, facts)| {
            *player == 7
                && *trigger == crate::award::trigger::ALLAY_DROP_ITEM_ON_BLOCK
                && facts
                    .item
                    .as_ref()
                    .is_some_and(|item| item.item().name() == "minecraft:cake")
                && facts.block_state
                    == Some(plank_data::blocks::default_state("minecraft:note_block").unwrap())
                && facts.position == Some(Vec3::new(2.5, 64.5, 0.5))
        }),
        "the liked player got the allay-drop trigger at the note block: {recorded:?}"
    );
}

#[test]
fn m11d_al_hears_nothing_far_away_or_with_no_ai() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:allay", Vec3::new(8.5, 64.0, 8.5));
    on_note_block_play(&mut world, BlockPos::new(40, 64, 8));
    assert_eq!(allay_data(&world, id).listener.selector_event, None);
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
    {
        mob.mob.no_ai = true;
    }
    on_note_block_play(&mut world, BlockPos::new(9, 64, 8));
    assert_eq!(allay_data(&world, id).listener.selector_event, None);
}

#[test]
fn m11d_al_dances_to_a_jukebox_and_stops() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:allay", Vec3::new(8.5, 64.0, 8.5));
    let jukebox = BlockPos::new(10, 64, 8);
    on_jukebox_play(&mut world, jukebox, true);
    let data = allay_data(&world, id);
    assert!(data.dancing);
    assert_eq!(data.jukebox_pos, Some(jukebox));
    // A second play keeps the first jukebox position.
    on_jukebox_play(&mut world, BlockPos::new(12, 64, 8), true);
    assert_eq!(allay_data(&world, id).jukebox_pos, Some(jukebox));
    // A stop elsewhere keeps dancing.
    on_jukebox_play(&mut world, BlockPos::new(12, 64, 8), false);
    assert!(allay_data(&world, id).dancing);
    on_jukebox_play(&mut world, jukebox, false);
    let data = allay_data(&world, id);
    assert!(!data.dancing);
    assert_eq!(data.jukebox_pos, None);
    // Too far: no dance.
    on_jukebox_play(&mut world, BlockPos::new(60, 64, 8), true);
    assert!(!allay_data(&world, id).dancing);
}

#[test]
fn m11d_al_should_stop_dancing() {
    use crate::world::flags::UpdateFlags;

    let mut h = harness();
    let jukebox = BlockPos::new(0, 64, 0);
    let state = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
    h.world.set_block_default(jukebox, state, UpdateFlags::ALL);
    h.mob(|cx| {
        assert!(should_stop_dancing(cx, None));
        assert!(!should_stop_dancing(cx, Some(jukebox)));
        // Beyond the jukebox_play notification radius.
        assert!(should_stop_dancing(cx, Some(BlockPos::new(30, 64, 0))));
        // Not a jukebox.
        assert!(should_stop_dancing(cx, Some(BlockPos::new(1, 64, 0))));
    });
}

#[test]
fn m11d_al_duplicates_with_an_amethyst_shard_while_dancing() {
    let mut h = harness();
    {
        let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind
        else {
            panic!();
        };
        let Species::Allay(data) = &mut mob.species else {
            panic!();
        };
        data.dancing = true;
        data.set_duplication_cooldown(0);
    }
    let player = 5;
    h.world.add_player(player_facts(
        player,
        Vec3::new(2.5, 64.0, 0.5),
        ItemId::from_name("minecraft:amethyst_shard").unwrap(),
    ));
    let result = h.mob(|cx| interact(cx, player, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    let allays: Vec<AllayData> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Mob(mob) => match &mob.species {
                Species::Allay(data) => Some(data.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(allays.len(), 2, "the clone exists");
    assert!(
        allays
            .iter()
            .all(|data| data.duplication_cooldown == DUPLICATION_COOLDOWN_TICKS),
        "both cooldowns reset"
    );
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(
                event,
                crate::entity::events::EntityEvent::EntityEvent { event: 18, .. }
            ))
    );
}

#[test]
fn m11d_al_does_not_duplicate_without_dancing_or_cooldown() {
    let count_allays = |h: &Harness| {
        h.world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| {
                matches!(&entity.kind, EntityKind::Mob(mob) if matches!(mob.species, Species::Allay(_)))
            })
            .count()
    };
    let mut h = harness();
    let player = 5;
    h.world.add_player(player_facts(
        player,
        Vec3::new(2.5, 64.0, 0.5),
        ItemId::from_name("minecraft:amethyst_shard").unwrap(),
    ));
    // Not dancing: the shard is taken as a hand item instead.
    let result = h.mob(|cx| interact(cx, player, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert_eq!(count_allays(&h), 1);
    // Dancing but on cooldown.
    let id = h.id;
    if let Some(entity) = h.world.context().entities.get_mut(id) {
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!()
        };
        let Species::Allay(data) = &mut mob.species else {
            panic!()
        };
        data.dancing = true;
        data.set_duplication_cooldown(1);
    }
    let result = h.mob(|cx| interact(cx, player, Hand::Main));
    assert_eq!(result, InteractionResult::Pass);
    assert_eq!(count_allays(&h), 1);
}

#[test]
fn m11d_al_gives_and_takes_an_item() {
    let mut h = harness();
    let player = 5;
    let stone = ItemId::from_name("minecraft:stone").unwrap();
    h.world
        .add_player(player_facts(player, Vec3::new(2.5, 64.0, 0.5), stone));
    let result = h.mob(|cx| interact(cx, player, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert_eq!(main_hand(&h.world, h.id), stack("minecraft:stone", 1));
    let uuid = h.world.players()[0].uuid;
    assert!(inbox(&h.world, h.id).iter().any(|note| matches!(
        note,
        AiNote::SetMemory(MemoryId::LikedPlayer, MemoryValue::Uuid(liked), None) if *liked == uuid
    )));
    // An empty hand takes it back: the hand is cleared, the player memory erased and the
    // item dropped at the player.
    h.world
        .add_player(player_facts(player, Vec3::new(2.5, 64.0, 0.5), ItemId::AIR));
    let result = h.mob(|cx| interact(cx, player, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert_eq!(main_hand(&h.world, h.id), ItemStack::EMPTY);
    assert!(
        inbox(&h.world, h.id)
            .iter()
            .any(|note| matches!(note, AiNote::EraseMemory(MemoryId::LikedPlayer)))
    );
}

#[test]
fn m11d_al_pickup_matches_the_held_item() {
    let mut h = harness();
    let stone = stack("minecraft:stone", 4);
    let dirt = stack("minecraft:dirt", 4);
    h.mob(|cx| {
        cx.mob_mut()
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, stack("minecraft:stone", 1));
        assert!(wants_to_pick_up(cx, &stone), "same item, room");
        assert!(!wants_to_pick_up(cx, &dirt), "other item");
    });
    // A full inventory refuses (one slot of 64).
    {
        let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind
        else {
            panic!();
        };
        let Species::Allay(data) = &mut mob.species else {
            panic!();
        };
        data.inventory = Some(stack("minecraft:stone", 64));
    }
    h.mob(|cx| {
        assert!(
            !wants_to_pick_up(cx, &stack("minecraft:stone", 1)),
            "no room"
        );
    });
    // No held item: nothing wanted.
    h.mob(|cx| {
        cx.mob_mut()
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, ItemStack::EMPTY);
        assert!(!wants_to_pick_up(cx, &stone));
        cx.mob_mut()
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, stack("minecraft:stone", 1));
    });
    // Empty the inventory, then a picked item goes in.
    {
        let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind
        else {
            panic!();
        };
        let Species::Allay(data) = &mut mob.species else {
            panic!();
        };
        data.inventory = None;
    }
    let spec = crate::entity::item::SpawnSpec {
        pos: [0.5, 64.0, 0.5],
        motion: [0.0, 0.0, 0.0],
        pickup_delay: 0,
        thrower: None,
    };
    let item = crate::entity::item::spawn(&mut h.world, stone, &spec).unwrap();
    h.mob(|cx| pick_up_item(cx, item));
    assert_eq!(
        allay_data(&h.world, h.id).inventory,
        Some(stack("minecraft:stone", 4))
    );
}

/// `SimpleContainer.canAddItem` / `moveItemToOccupiedSlotsWithSameType`: a partial merge into
/// a matching, not full slot is accepted (the excess stays), and a stack with different
/// components never merges. `Allay.wantsToPickUp` asks the inventory first.
#[test]
fn m11d_al_pickup_is_partial_and_component_aware() {
    let mut h = harness();
    h.mob(|cx| {
        cx.mob_mut()
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, stack("minecraft:stone", 1));
    });
    set_inventory(&mut h.world, h.id, Some(stack("minecraft:stone", 60)));
    let spec = crate::entity::item::SpawnSpec {
        pos: [0.5, 64.0, 0.5],
        motion: [0.0, 0.0, 0.0],
        pickup_delay: 0,
        thrower: None,
    };
    let drop =
        crate::entity::item::spawn(&mut h.world, stack("minecraft:stone", 8), &spec).unwrap();
    h.mob(|cx| assert!(wants_to_pick_up(cx, &stack("minecraft:stone", 8))));
    h.mob(|cx| pick_up_item(cx, drop));
    assert_eq!(
        allay_data(&h.world, h.id).inventory,
        Some(stack("minecraft:stone", 64))
    );
    assert!(
        h.world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .any(|event| matches!(
                event,
                EntityEvent::TakeItem { item, amount: 4, .. } if item == drop
            )),
        "the eight-item drop gave four"
    );
    // Same item, different custom names: not the same components, so no pickup.
    set_inventory(&mut h.world, h.id, Some(named("minecraft:stone", 1, "A")));
    h.mob(|cx| {
        assert!(wants_to_pick_up(cx, &named("minecraft:stone", 1, "A")));
        assert!(!wants_to_pick_up(cx, &named("minecraft:stone", 1, "B")));
    });
}

fn set_inventory(world: &mut MemoryWorld, id: i32, inventory: Option<ItemStack>) {
    let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind else {
        panic!("not a mob")
    };
    let Species::Allay(data) = &mut mob.species else {
        panic!("not an allay")
    };
    data.inventory = inventory;
}

fn named(name: &str, count: i32, text: &str) -> ItemStack {
    let mut stack = stack(name, count);
    stack.set(
        plank_items::ComponentType::CUSTOM_NAME,
        plank_items::ComponentValue::Text(std::sync::Arc::new(
            plank_items::components::text::Text::literal(text),
        )),
    );
    stack
}

// =============================================================================================
// Flying
// =============================================================================================

#[test]
fn m11d_al_flying_move_control_hovers() {
    use crate::entity::ai::control::MoveControl;

    let mut h = harness();
    let mut moves = MoveControl::default();
    moves.set_wanted_position(3.0, 70.0, 0.5, 2.0);
    h.mob(|cx| {
        crate::entity::ai::goal::flying::flying_move_tick_with(
            cx,
            &mut moves,
            crate::entity::ai::goal::flying::ALLAY_MAX_TURN,
            true,
        );
        assert!(cx.base().no_gravity, "a moving flying mob has no gravity");
        assert!(cx.mob().mob.body.zza > 0.0, "the flying speed drives it");
        assert!(cx.mob().mob.body.yya > 0.0, "the target above pulls it up");
        // Waiting: the inputs clear but the hovering allay keeps gravity off.
        crate::entity::ai::goal::flying::flying_move_tick_with(
            cx,
            &mut moves,
            crate::entity::ai::goal::flying::ALLAY_MAX_TURN,
            true,
        );
        assert!(cx.base().no_gravity, "hovers in place");
        assert_eq!(cx.mob().mob.body.zza, 0.0);
        assert_eq!(cx.mob().mob.body.yya, 0.0);
    });
}

/// On the ground the pace comes from the walking attribute, a target below takes the
/// negative vertical input, and a target at the mob's own position consumes the
/// operation, clears both inputs and leaves pace and yaw alone.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "expected pace narrows the same way"
)]
fn m11d_al_flying_move_control_ground_pace_downward_and_tiny_target() {
    use crate::entity::ai::control::{MoveControl, MoveOperation};

    let mut h = harness();
    let walk = h.mob(|cx| cx.attribute("minecraft:movement_speed"));
    h.mob(|cx| {
        cx.base_mut().on_ground = true;
    });
    let mut moves = MoveControl::default();
    moves.set_wanted_position(AT.x, AT.y - 4.0, AT.z, 2.0);
    h.mob(|cx| {
        crate::entity::ai::goal::flying::flying_move_tick_with(
            cx,
            &mut moves,
            crate::entity::ai::goal::flying::ALLAY_MAX_TURN,
            true,
        );
    });
    let pace = (2.0 * walk) as f32;
    let body = h.mob(|cx| cx.mob().mob.body);
    assert_eq!(
        body.speed.to_bits(),
        pace.to_bits(),
        "the ground pace drives it"
    );
    assert_eq!(body.zza.to_bits(), pace.to_bits());
    assert_eq!(
        body.yya.to_bits(),
        (-pace).to_bits(),
        "a target below takes the negative vertical input"
    );
    h.mob(|cx| {
        cx.base_mut().yaw = 12.0;
        let body = &mut cx.mob_mut().mob.body;
        body.speed = 0.77;
        body.zza = 0.55;
        body.yya = 0.44;
    });
    moves.set_wanted_position(AT.x, AT.y, AT.z, 3.0);
    h.mob(|cx| {
        crate::entity::ai::goal::flying::flying_move_tick_with(
            cx,
            &mut moves,
            crate::entity::ai::goal::flying::ALLAY_MAX_TURN,
            true,
        );
    });
    assert_eq!(moves.operation, MoveOperation::Wait, "consumed");
    let (yaw, body, no_gravity) =
        h.mob(|cx| (cx.base().yaw, cx.mob().mob.body, cx.base().no_gravity));
    assert!(no_gravity, "gravity is set before the tiny-target exit");
    assert_eq!(yaw.to_bits(), 12.0_f32.to_bits(), "the yaw is untouched");
    assert_eq!(
        body.speed.to_bits(),
        0.77_f32.to_bits(),
        "the pace is untouched"
    );
    assert_eq!(body.zza, 0.0);
    assert_eq!(body.yya, 0.0);
}

/// The allay travel moves by the motion and scales it by the air factor.
#[test]
fn m11d_al_travel_moves_and_scales_the_motion() {
    let mut h = harness();
    h.mob(|cx| {
        cx.base_mut().motion = Vec3::new(0.1, 0.0, 0.0);
        cx.base_mut().physics.in_water = false;
    });
    h.mob(|cx| {
        let _ = travel(cx.world, cx.id);
    });
    let motion = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .motion;
    assert_eq!(motion.x, 0.1 * f64::from(0.91_f32), "{motion:?}");
}

// =============================================================================================
// Oracle lines
// =============================================================================================

/// The allay's `A`, `N` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_al_mobdata_lines_match_the_oracle() {
    const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in MOBDATA_D.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"allay") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => n_line(path),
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
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "the A, N and 18 S lines");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The `N` line of mob type `path` (navigation properties and non-default maluses).
fn n_line(path: &str) -> String {
    use std::fmt::Write as _;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;

    let mut world = MemoryWorld::new();
    let id = world.add_mob(&format!("minecraft:{path}"), AT);
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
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

/// The allay's `R` placement lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "the fixture replay and line formatting"
)]
fn m11d_al_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::loot::random::LegacyRandom;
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
            if !options["types"].split(',').any(|name| name == "allay") {
                continue;
            }
            for seed in options["seeds"].split(',') {
                let seed: i64 = seed.parse().unwrap();
                let key = format!("R {} {idx} allay {seed}", f.name);
                let Some(hash) = expected.get(key.as_str()) else {
                    continue;
                };
                let pos = BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                let type_id = allay_type();
                let entity = super::super::super::spawn::create(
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
                let type_rule = check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
                let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                world.context().random = l;
                let obstruction = check_obstruction(&world, &entity);
                let line = format!(
                    "R {} {idx} allay {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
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
                if digest(&line) != *hash {
                    failures.push(line);
                }
            }
        }
    }
    assert!(checked >= 6, "three fixtures, two seeds ({checked})");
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
            let pos = BlockPos::new(x, 0, z);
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

/// The brain trace case's matched prefix: every tick of the prefix is identical to the
/// oracle's `T` lines; the first divergence is reported with both lines.
///
/// `dt_brain allay 0` matches 40 ticks: the stroll target and its 8-node path, the flying
/// move control and `travelFlying`. From tick 40 the yaw differs by one ulp (`439d8008`
/// against the oracle's `439d8007`), the same kind of accumulated rotation rounding the
/// turtle and fox traces document.
#[test]
fn m11d_al_brain_trace_prefix_matches_the_oracle() {
    const FX: &str = include_str!("../../../ai/testdata/d_brain.fx");
    const MATCHED_PREFIX: usize = 40;
    let expected = crate::entity::ai::oracle_d::brain_trace_lines();
    let actual = crate::entity::mob::trace::run_case_in(&[FX], "dt_brain", 0);
    assert_eq!(actual.len(), 121);
    let first = actual
        .iter()
        .enumerate()
        .find(|(tick, line)| expected.get(&format!("dt_brain:allay:0:{tick}")) != Some(*line));
    let matched = first.as_ref().map_or(121, |(tick, _)| *tick);
    println!("allay dt_brain trace: matched {matched} of 121 ticks");
    let (plank, oracle) = match &first {
        Some((tick, line)) => (
            (*line).clone(),
            expected
                .get(&format!("dt_brain:allay:0:{tick}"))
                .cloned()
                .unwrap_or_default(),
        ),
        None => (String::new(), String::new()),
    };
    if matched < 121 {
        println!("  plank:  {plank}\n  oracle: {oracle}");
    }
    assert!(
        matched >= MATCHED_PREFIX,
        "first divergence at tick {matched}, expected the {MATCHED_PREFIX}-tick prefix\n  plank:  {plank}\n  oracle: {oracle}"
    );
}

/// The step heals every tenth tick, stops dancing only on a twentieth tick with no
/// jukebox in reach, and counts the duplication cooldown down last.
#[test]
fn m11d_al_ai_step_heals_stops_dancing_and_cools_down_in_order() {
    let mut h = harness();
    let set_state = |h: &mut Harness, tick: i32, dancing: bool, cooldown: i64| {
        h.world
            .context()
            .entities
            .get_mut(h.id)
            .unwrap()
            .base
            .tick_count = tick;
        let entity = h.world.context().entities.get_mut(h.id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        mob.living.health = 5.0;
        let Species::Allay(data) = &mut mob.species else {
            panic!("an allay");
        };
        data.dancing = dancing;
        data.jukebox_pos = None;
        data.set_duplication_cooldown(cooldown);
    };
    let health = |h: &Harness| {
        let entity = h.world.context_ref().entities.get(h.id).unwrap();
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("a mob");
        };
        mob.living.health
    };

    // Tick 20: heal, dance stop (no jukebox), cooldown 3 to 2.
    set_state(&mut h, 20, true, 3);
    h.mob(ai_step);
    assert_eq!(health(&h), 6.0);
    let data = allay_data(&h.world, h.id);
    assert!(!data.dancing);
    assert_eq!(data.jukebox_pos, None);
    assert_eq!(data.duplication_cooldown, 2);

    // Tick 30 heals but cannot stop the dance; the cooldown still falls.
    set_state(&mut h, 30, true, 2);
    h.mob(ai_step);
    assert_eq!(health(&h), 6.0);
    let data = allay_data(&h.world, h.id);
    assert!(data.dancing, "the dance check runs every twenty ticks");
    assert_eq!(data.duplication_cooldown, 1);

    // Tick 31: no heal, no dance check, cooldown down to zero.
    set_state(&mut h, 31, true, 1);
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .tick_count = 31;
    {
        let entity = h.world.context().entities.get_mut(h.id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        mob.living.health = 5.0;
    }
    h.mob(ai_step);
    assert_eq!(health(&h), 5.0);
    let data = allay_data(&h.world, h.id);
    assert!(data.dancing);
    assert_eq!((data.duplication_cooldown, data.can_duplicate), (0, true));
}

/// The held item drops once and posts one `unequip`, also when the equipment roll took it.
#[test]
fn a_killed_allay_drops_and_unequips_its_held_item_once() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:allay", AT);
    let held = stack("minecraft:emerald", 1);
    let entity = world.context().entities.get_mut(id).unwrap();
    entity.base.tick_count = 1;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    mob.mob.equipment.set(EquipmentSlot::Mainhand, held.clone());
    mob.mob.drop_chances.set(EquipmentSlot::Mainhand, 2.0);
    world.listen(BlockPos::new(0, 64, 0), 16);
    world.take_game_events();
    let source = crate::living::damage::DamageSource::of("minecraft:generic");
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 100.0);
    assert!(outcome.died);
    let unequips = world
        .take_game_events()
        .iter()
        .filter(|post| post.event == crate::world::game_event::GameEvent::UNEQUIP)
        .count();
    assert_eq!(unequips, 1);
    let drops = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| {
            matches!(&entity.kind, EntityKind::Item(item) if item.stack().item() == held.item())
        })
        .count();
    assert_eq!(drops, 1);
}

/// An allay with an emerald in its hand, a floor and a second emerald six blocks away; runs
/// 300 ticks and returns whether the allay has fetched it.
fn fetches_an_item_six_blocks_away(flag: bool) -> bool {
    let mut world = MemoryWorld::new();
    let floor = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -12..=12 {
        for z in -12..=12 {
            world.put(BlockPos::new(x, 63, z), floor);
        }
    }
    let id = world.add_mob("minecraft:allay", AT);
    {
        let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind else {
            panic!("not a mob");
        };
        mob.mob
            .equipment
            .set(EquipmentSlot::Mainhand, stack("minecraft:emerald", 1));
        mob.mob.can_pick_up_loot = flag;
    }
    let spec = crate::entity::item::SpawnSpec {
        pos: [6.5, 64.0, 0.5],
        motion: [0.0; 3],
        pickup_delay: 0,
        thrower: None,
    };
    crate::entity::item::spawn(&mut world, stack("minecraft:emerald", 1), &spec).unwrap();
    for _ in 0..300 {
        world.step(1);
        if allay_data(&world, id).inventory.is_some() {
            return true;
        }
    }
    false
}

/// `Allay.canPickUpLoot` is asked by `GoToWantedItem` too: a held item is enough, whatever
/// the stored flag says.
#[test]
fn an_allay_flies_to_an_item_like_the_one_it_holds() {
    assert!(
        fetches_an_item_six_blocks_away(true),
        "control: with the stored flag on, the allay fetches the item"
    );
    assert!(
        fetches_an_item_six_blocks_away(false),
        "a new allay (flag off) fetches the item"
    );
}
