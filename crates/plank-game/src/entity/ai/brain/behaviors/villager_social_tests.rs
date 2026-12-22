//! WG tests: the social behaviors (`SocializeAtBell`, `ShowTradesToPlayer`, `GiveGiftToHero`,
//! `TradeWithVillager`), the gossip exchange, the item exchange and the breeding interaction.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp,
    reason = "test data"
)]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::{GiveGiftToHeroState, ShowTradesToPlayerState, TradeWithVillagerState};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behaviors::interact::InteractWith;
use crate::entity::ai::brain::behaviors::villager::VillagerBehavior;
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryValue, NearestVisible, PositionTracker, WalkTarget,
};
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::MobCtx;
use crate::entity::mob::kinds::villager;
use crate::living::effects::MobEffectInstance;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::memory::MemoryPlayers;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);
const PLAYER: i32 = 900;
const E_SEED: i64 = 11;
const G_SEED: i64 = 33;

fn harness() -> Harness {
    let mut h = Harness::new("minecraft:villager", AT);
    h.world.seed_randoms(E_SEED, 22, G_SEED);
    h
}

/// The villager record of the harness mob.
fn with_villager(h: &mut Harness, f: impl FnOnce(&mut villager::VillagerState)) {
    let id = h.id;
    let Some(crate::entity::EntityKind::Mob(mob)) =
        h.world.context().entities.get_mut(id).map(|e| &mut e.kind)
    else {
        panic!("not a mob");
    };
    f(villager::state_mut(mob).unwrap());
}

/// Runs `f` with a player port that answers effects (the harness's own runs have no players).
fn run_with<R>(
    h: &mut Harness,
    players: &mut MemoryPlayers,
    f: impl FnOnce(&mut AiCx<'_, '_>) -> R,
) -> R {
    let mut mob = MobCtx {
        world: &mut h.world,
        players,
        id: h.id,
    };
    let mut cx = AiCx {
        mob: &mut mob,
        nav: &mut h.nav,
        moves: &mut h.moves,
        look: &mut h.look,
        jump: &mut h.jump,
        sensing: &mut h.sensing,
    };
    f(&mut cx)
}

/// A player in the level and in the port, holding `hand` in its main hand.
fn add_player(h: &mut Harness, pos: Vec3, hand: ItemId) -> MemoryPlayers {
    let mut facts = PlayerFacts::standing(PLAYER, pos);
    facts.hands[0] = hand;
    h.world.add_player(facts);
    let mut players = MemoryPlayers::new();
    players.add(facts);
    players
}

/// Gives the port's player the hero of the village effect.
fn make_hero(players: &mut MemoryPlayers) {
    let hero = plank_data::effects::mob_effect_id("minecraft:hero_of_the_village").unwrap();
    players
        .get_mut(PLAYER)
        .unwrap()
        .state
        .effects
        .add(MobEffectInstance::new(u32::from(hero), 200, 0));
}

fn memories(ids: &[MemoryId]) -> Memories {
    let mut memories = Memories::default();
    for &id in ids {
        memories.register(id);
    }
    memories
}

/// A level seed whose first `nextInt(100)` draw is `roll`.
fn level_seed_for(roll: i32) -> i64 {
    (0..100_000)
        .find(|seed| {
            let mut random = LegacyRandom::new(*seed);
            random.next_int_bounded(100) == roll
        })
        .unwrap()
}

fn meeting_point(pos: BlockPos) -> MemoryValue {
    MemoryValue::GlobalPos {
        dimension: "minecraft:overworld".to_owned(),
        pos,
    }
}

fn visible(entities: Vec<EntityRef>) -> MemoryValue {
    MemoryValue::Visible(NearestVisible::new(entities))
}

/// The stacks of the item entities in the level.
fn dropped(h: &Harness) -> Vec<ItemStack> {
    h.world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            crate::entity::EntityKind::Item(item) => Some(item.stack().clone()),
            _ => None,
        })
        .collect()
}

fn mainhand(h: &Harness) -> ItemStack {
    let Some(crate::entity::EntityKind::Mob(mob)) =
        h.world.context_ref().entities.get(h.id).map(|e| &e.kind)
    else {
        panic!("not a mob");
    };
    mob.mob.equipment.get(EquipmentSlot::Mainhand).clone()
}

fn mainhand_drop_chance(h: &Harness) -> f32 {
    let Some(crate::entity::EntityKind::Mob(mob)) =
        h.world.context_ref().entities.get(h.id).map(|e| &e.kind)
    else {
        panic!("not a mob");
    };
    mob.mob.drop_chances.get(EquipmentSlot::Mainhand)
}

/// Whether two entity randoms are at the same state (they keep their seed private): the next
/// draws agree.
fn same_entity_random(
    a: &crate::util::java_random::JavaRandom,
    b: &crate::util::java_random::JavaRandom,
) -> bool {
    let (mut a, mut b) = (a.clone(), b.clone());
    (0..4).all(|_| a.next_int(10000) == b.next_int(10000))
}

// =============================================================================================
// SocializeAtBell
// =============================================================================================

fn bell_memories() -> Memories {
    memories(&[
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::MeetingPoint,
        MemoryId::NearestVisibleLivingEntities,
        MemoryId::InteractionTarget,
    ])
}

#[test]
fn m11e_wg_socialize_at_bell_targets_the_closest_visible_villager() {
    let mut h = harness();
    let partner = h
        .world
        .add_mob("minecraft:villager", Vec3::new(3.5, 64.0, 0.5));
    h.world.seed_randoms(E_SEED, level_seed_for(0), G_SEED);
    let mut m = bell_memories();
    m.set(
        MemoryId::MeetingPoint,
        meeting_point(BlockPos::new(0, 64, 0)),
    );
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        visible(vec![EntityRef::Stored(partner)]),
    );
    let mut kind = VillagerBehavior::SocializeAtBell;
    assert!(h.run(|cx| kind.trigger(cx, &mut m, 0)));
    assert_eq!(
        m.entity(MemoryId::InteractionTarget),
        Some(EntityRef::Stored(partner))
    );
    assert_eq!(
        m.get(MemoryId::LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(
            EntityRef::Stored(partner),
            true
        )))
    );
    assert_eq!(
        m.get(MemoryId::WalkTarget),
        Some(&MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Entity(EntityRef::Stored(partner), false),
            speed: 0.3,
            close_enough: 1,
        }))
    );
}

#[test]
fn m11e_wg_socialize_at_bell_no_draw_when_accessors_fail() {
    let mut h = harness();
    let before = h.world.context().random.clone();
    // The interaction target must be absent: with one set the one-shot refuses before the draw.
    let mut m = bell_memories();
    m.set(
        MemoryId::MeetingPoint,
        meeting_point(BlockPos::new(0, 64, 0)),
    );
    m.set(MemoryId::NearestVisibleLivingEntities, visible(Vec::new()));
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Stored(h.id)),
    );
    let mut kind = VillagerBehavior::SocializeAtBell;
    assert!(!h.run(|cx| kind.trigger(cx, &mut m, 0)));
    assert_eq!(h.world.context().random, before, "no level draw");
}

#[test]
fn m11e_wg_socialize_at_bell_draws_once_after_the_accessors() {
    let mut h = harness();
    let partner = h
        .world
        .add_mob("minecraft:villager", Vec3::new(3.5, 64.0, 0.5));
    let seed = level_seed_for(0);
    h.world.seed_randoms(E_SEED, seed, G_SEED);
    let mut reference = LegacyRandom::new(seed).with_float_double();
    reference.next_int_bounded(100);
    let mut m = bell_memories();
    m.set(
        MemoryId::MeetingPoint,
        meeting_point(BlockPos::new(0, 64, 0)),
    );
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        visible(vec![EntityRef::Stored(partner)]),
    );
    let mut kind = VillagerBehavior::SocializeAtBell;
    assert!(h.run(|cx| kind.trigger(cx, &mut m, 0)));
    assert_eq!(h.world.context().random, reference, "exactly one draw");
}

#[test]
fn m11e_wg_socialize_at_bell_needs_the_meeting_point_near_and_in_dimension() {
    let mut h = harness();
    h.world.seed_randoms(E_SEED, level_seed_for(0), G_SEED);
    let mut m = bell_memories();
    m.set(MemoryId::NearestVisibleLivingEntities, visible(Vec::new()));
    // Too far: block centre (10.5, 64.5, 0.5) is more than 4 from the body.
    m.set(
        MemoryId::MeetingPoint,
        meeting_point(BlockPos::new(10, 64, 0)),
    );
    let mut kind = VillagerBehavior::SocializeAtBell;
    assert!(!h.run(|cx| kind.trigger(cx, &mut m, 0)));
    // Another dimension.
    m.set(
        MemoryId::MeetingPoint,
        meeting_point(BlockPos::new(0, 64, 0)),
    );
    if let Some(MemoryValue::GlobalPos { dimension, .. }) = m.get_mut(MemoryId::MeetingPoint) {
        *dimension = "minecraft:the_nether".to_owned();
    }
    assert!(!h.run(|cx| kind.trigger(cx, &mut m, 0)));
}

#[test]
fn m11e_wg_socialize_at_bell_skips_a_villager_farther_than_32_squared() {
    let mut h = harness();
    let far = h
        .world
        .add_mob("minecraft:villager", Vec3::new(9.5, 64.0, 0.5));
    h.world.seed_randoms(E_SEED, level_seed_for(0), G_SEED);
    let mut m = bell_memories();
    m.set(
        MemoryId::MeetingPoint,
        meeting_point(BlockPos::new(0, 64, 0)),
    );
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        visible(vec![EntityRef::Stored(far)]),
    );
    let mut kind = VillagerBehavior::SocializeAtBell;
    assert!(h.run(|cx| kind.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::InteractionTarget), "81 > 32");
    assert!(!m.has(MemoryId::WalkTarget));
}

// =============================================================================================
// ShowTradesToPlayer
// =============================================================================================

fn offers_with_matching_trades() -> crate::village::offers::MerchantOffers {
    use crate::village::offers::{ItemCost, MerchantOffers, Offer};

    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let wheat = ItemId::from_name("minecraft:wheat").unwrap();
    let bread = ItemId::from_name("minecraft:bread").unwrap();
    let cookie = ItemId::from_name("minecraft:cookie").unwrap();
    let mut offers = MerchantOffers::new();
    // Cost A is the held item.
    offers.push(Offer::new(
        ItemCost::simple(emerald, 1),
        None,
        ItemStack::of(bread, 1),
        12,
        1,
        0.05,
    ));
    // Cost B is the held item.
    offers.push(Offer::new(
        ItemCost::simple(wheat, 3),
        Some(ItemCost::simple(emerald, 1)),
        ItemStack::of(cookie, 2),
        12,
        1,
        0.05,
    ));
    // Out of stock: never displayed.
    let mut out = Offer::new(
        ItemCost::simple(emerald, 1),
        None,
        ItemStack::of(bread, 1),
        1,
        1,
        0.05,
    );
    out.uses = 1;
    offers.push(out);
    // Does not cost the held item.
    offers.push(Offer::new(
        ItemCost::simple(wheat, 2),
        None,
        ItemStack::of(bread, 1),
        12,
        1,
        0.05,
    ));
    offers
}

#[test]
fn m11e_wg_show_trades_displays_the_offers_that_cost_the_held_item() {
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let mut h = harness();
    add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), emerald);
    with_villager(&mut h, |state| {
        state.offers = Some(offers_with_matching_trades());
    });
    let mut m = memories(&[MemoryId::InteractionTarget, MemoryId::LookTarget]);
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::ShowTradesToPlayer(ShowTradesToPlayerState::NEW);
    assert!(h.run(|cx| kind.check_extra(cx, &mut m)));
    h.run(|cx| kind.start(cx, &mut m, 0));
    h.run(|cx| kind.tick(cx, &mut m, 0));
    let VillagerBehavior::ShowTradesToPlayer(state) = &kind else {
        panic!("the show-trades variant");
    };
    assert_eq!(state.display_items.len(), 2, "in stock and costing emerald");
    assert_eq!(state.look_time, ShowTradesToPlayerState::MAX_LOOK_TIME - 1);
    assert_eq!(mainhand(&h).item().name(), "minecraft:bread");
    assert_eq!(mainhand_drop_chance(&h), 0.0);
}

#[test]
fn m11e_wg_show_trades_cycles_every_40_ticks() {
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let mut h = harness();
    add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), emerald);
    with_villager(&mut h, |state| {
        state.offers = Some(offers_with_matching_trades());
    });
    let mut m = memories(&[MemoryId::InteractionTarget, MemoryId::LookTarget]);
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::ShowTradesToPlayer(ShowTradesToPlayerState::NEW);
    h.run(|cx| kind.start(cx, &mut m, 0));
    for _ in 0..40 {
        h.run(|cx| kind.tick(cx, &mut m, 0));
    }
    let VillagerBehavior::ShowTradesToPlayer(state) = &kind else {
        panic!("the show-trades variant");
    };
    assert_eq!(state.display_index, 1, "the 40th tick advanced the display");
    assert_eq!(mainhand(&h).item().name(), "minecraft:cookie");
}

#[test]
fn m11e_wg_show_trades_clears_the_hand_when_the_held_item_changes() {
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let diamond = ItemId::from_name("minecraft:diamond").unwrap();
    let mut h = harness();
    add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), emerald);
    with_villager(&mut h, |state| {
        state.offers = Some(offers_with_matching_trades());
    });
    let mut m = memories(&[MemoryId::InteractionTarget, MemoryId::LookTarget]);
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::ShowTradesToPlayer(ShowTradesToPlayerState::NEW);
    h.run(|cx| kind.start(cx, &mut m, 0));
    h.run(|cx| kind.tick(cx, &mut m, 0));
    assert!(!mainhand(&h).is_empty());
    // The player swaps to another item: nothing matches, the hand is cleared.
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(1.0, 64.0, 0.5));
    facts.hands[0] = diamond;
    h.world.set_players(vec![facts]);
    h.run(|cx| kind.tick(cx, &mut m, 0));
    assert!(mainhand(&h).is_empty());
    assert_eq!(
        mainhand_drop_chance(&h),
        crate::entity::mob::equipment::DEFAULT_DROP_CHANCE
    );
    let VillagerBehavior::ShowTradesToPlayer(state) = &kind else {
        panic!("the show-trades variant");
    };
    assert!(state.display_items.is_empty());
}

#[test]
fn m11e_wg_show_trades_empty_display_caps_look_time_then_counts_down() {
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let diamond = ItemId::from_name("minecraft:diamond").unwrap();
    let mut h = harness();
    add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), emerald);
    with_villager(&mut h, |state| {
        state.offers = Some(offers_with_matching_trades());
    });
    let mut m = memories(&[MemoryId::InteractionTarget, MemoryId::LookTarget]);
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::ShowTradesToPlayer(ShowTradesToPlayerState::NEW);
    h.run(|cx| kind.start(cx, &mut m, 0));
    h.run(|cx| kind.tick(cx, &mut m, 0));
    // The player swaps to an item no offer costs: the display empties, so the long
    // look time is capped at the starting value before the tick's decrement.
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(1.0, 64.0, 0.5));
    facts.hands[0] = diamond;
    h.world.set_players(vec![facts]);
    h.run(|cx| kind.tick(cx, &mut m, 0));
    {
        let VillagerBehavior::ShowTradesToPlayer(state) = &kind else {
            panic!("the show-trades variant");
        };
        assert!(state.display_items.is_empty());
        assert_eq!(
            state.look_time,
            ShowTradesToPlayerState::STARTING_LOOK_TIME - 1,
            "the cap applies before the decrement"
        );
    }
    // Without a target the tick ends at once: no further decrement.
    m.erase(MemoryId::InteractionTarget);
    h.run(|cx| kind.tick(cx, &mut m, 0));
    let VillagerBehavior::ShowTradesToPlayer(state) = &kind else {
        panic!("the show-trades variant");
    };
    assert_eq!(
        state.look_time,
        ShowTradesToPlayerState::STARTING_LOOK_TIME - 1,
        "a missing target leaves the look time alone"
    );
}

#[test]
fn m11e_wg_show_trades_unchanged_held_item_keeps_the_display() {
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let mut h = harness();
    add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), emerald);
    with_villager(&mut h, |state| {
        state.offers = Some(offers_with_matching_trades());
    });
    let mut m = memories(&[MemoryId::InteractionTarget, MemoryId::LookTarget]);
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::ShowTradesToPlayer(ShowTradesToPlayerState::NEW);
    h.run(|cx| kind.start(cx, &mut m, 0));
    h.run(|cx| kind.tick(cx, &mut m, 0));
    // The held item is unchanged, so the display is not rebuilt even when the
    // offers behind it go away, and the look time is not reset.
    with_villager(&mut h, |state| {
        state.offers = Some(crate::village::offers::MerchantOffers::new());
    });
    h.run(|cx| kind.tick(cx, &mut m, 0));
    let VillagerBehavior::ShowTradesToPlayer(state) = &kind else {
        panic!("the show-trades variant");
    };
    assert_eq!(
        state.display_items.len(),
        2,
        "the display survives unchanged"
    );
    assert_eq!(
        state.look_time,
        ShowTradesToPlayerState::MAX_LOOK_TIME - 2,
        "only the tick's decrement applies"
    );
}

#[test]
fn m11e_wg_show_trades_refuses_a_baby_a_far_or_missing_target() {
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let mut h = harness();
    add_player(&mut h, Vec3::new(20.0, 64.0, 0.5), emerald);
    let mut m = memories(&[MemoryId::InteractionTarget, MemoryId::LookTarget]);
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::ShowTradesToPlayer(ShowTradesToPlayerState::NEW);
    // Too far (20 blocks).
    assert!(!h.run(|cx| kind.check_extra(cx, &mut m)));
    // Close, but a baby.
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(1.0, 64.0, 0.5));
    facts.hands[0] = emerald;
    h.world.set_players(vec![facts]);
    h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24000);
    assert!(!h.run(|cx| kind.check_extra(cx, &mut m)));
    // Adult, close, but no target.
    h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = 0);
    m.erase(MemoryId::InteractionTarget);
    assert!(!h.run(|cx| kind.check_extra(cx, &mut m)));
}

#[test]
fn m11e_wg_show_trades_stop_erases_the_target_and_the_hand() {
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let mut h = harness();
    add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), emerald);
    with_villager(&mut h, |state| {
        state.offers = Some(offers_with_matching_trades());
    });
    let mut m = memories(&[MemoryId::InteractionTarget, MemoryId::LookTarget]);
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::ShowTradesToPlayer(ShowTradesToPlayerState::NEW);
    h.run(|cx| kind.start(cx, &mut m, 0));
    h.run(|cx| kind.tick(cx, &mut m, 0));
    h.run(|cx| kind.stop(cx, &mut m, 0));
    assert!(!m.has(MemoryId::InteractionTarget));
    assert!(mainhand(&h).is_empty());
    let VillagerBehavior::ShowTradesToPlayer(state) = &kind else {
        panic!("the show-trades variant");
    };
    assert_eq!(state.player_item, None);
}

// =============================================================================================
// GiveGiftToHero
// =============================================================================================

fn gift_memories() -> Memories {
    memories(&[
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::InteractionTarget,
        MemoryId::NearestVisiblePlayer,
    ])
}

#[test]
fn m11e_wg_give_gift_needs_a_hero_and_counts_down_only_then() {
    let mut h = harness();
    let mut players = add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), ItemId::AIR);
    let mut m = gift_memories();
    m.set(
        MemoryId::NearestVisiblePlayer,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::GiveGiftToHero(GiveGiftToHeroState::NEW);
    assert!(!run_with(&mut h, &mut players, |cx| kind.check_extra(cx, &mut m)));
    let VillagerBehavior::GiveGiftToHero(state) = &kind else {
        panic!("the gift variant");
    };
    assert_eq!(state.time_until_next_gift, 600, "no hero: no countdown");
    make_hero(&mut players);
    assert!(!run_with(&mut h, &mut players, |cx| kind.check_extra(cx, &mut m)));
    let VillagerBehavior::GiveGiftToHero(state) = &kind else {
        panic!("the gift variant");
    };
    assert_eq!(state.time_until_next_gift, 599, "a hero was visible");
    // Past the cooldown: it starts.
    if let VillagerBehavior::GiveGiftToHero(state) = &mut kind {
        state.time_until_next_gift = 0;
    }
    assert!(run_with(&mut h, &mut players, |cx| kind.check_extra(cx, &mut m)));
}

#[test]
fn m11e_wg_give_gift_throws_the_profession_table_at_the_hero() {
    let mut h = harness();
    let mut players = add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), ItemId::AIR);
    make_hero(&mut players);
    with_villager(&mut h, |state| {
        state.data.profession = villager::data::profession_id("armorer").unwrap();
    });
    let mut m = gift_memories();
    m.set(
        MemoryId::NearestVisiblePlayer,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::GiveGiftToHero(GiveGiftToHeroState::NEW);
    if let VillagerBehavior::GiveGiftToHero(state) = &mut kind {
        state.time_until_next_gift = 0;
    }
    assert!(run_with(&mut h, &mut players, |cx| kind.check_extra(cx, &mut m)));
    run_with(&mut h, &mut players, |cx| kind.start(cx, &mut m, 100));
    assert_eq!(
        m.entity(MemoryId::InteractionTarget),
        Some(EntityRef::Player(PLAYER))
    );
    // The head turn delay has not passed yet.
    run_with(&mut h, &mut players, |cx| kind.tick(cx, &mut m, 100));
    assert!(dropped(&h).is_empty());
    run_with(&mut h, &mut players, |cx| kind.tick(cx, &mut m, 121));
    let thrown = dropped(&h);
    assert_eq!(thrown.len(), 1);
    assert!(
        [
            "minecraft:chainmail_helmet",
            "minecraft:chainmail_chestplate",
            "minecraft:chainmail_leggings",
            "minecraft:chainmail_boots",
        ]
        .contains(&thrown[0].item().name()),
        "the armorer table: {}",
        thrown[0].item().name()
    );
    // The gift ends the run.
    assert!(!run_with(&mut h, &mut players, |cx| kind
        .can_still_use(cx, &mut m, 121)));
}

#[test]
fn m11e_wg_give_gift_waits_for_the_head_turn_delay_to_pass() {
    let mut h = harness();
    let mut players = add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), ItemId::AIR);
    make_hero(&mut players);
    let mut m = gift_memories();
    m.set(
        MemoryId::NearestVisiblePlayer,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::GiveGiftToHero(GiveGiftToHeroState::NEW);
    if let VillagerBehavior::GiveGiftToHero(state) = &mut kind {
        state.time_until_next_gift = 0;
    }
    assert!(run_with(&mut h, &mut players, |cx| kind.check_extra(cx, &mut m)));
    run_with(&mut h, &mut players, |cx| kind.start(cx, &mut m, 100));
    // Exactly the delay later the head turn is not yet finished: the villager
    // looks at the hero but throws nothing.
    run_with(&mut h, &mut players, |cx| kind.tick(cx, &mut m, 120));
    assert!(dropped(&h).is_empty(), "the delay has not passed yet");
    assert_eq!(
        m.get(MemoryId::LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(
            EntityRef::Player(PLAYER),
            true
        ))),
        "the look step runs before the delay test"
    );
    // One tick past the delay the gift goes.
    run_with(&mut h, &mut players, |cx| kind.tick(cx, &mut m, 121));
    assert_eq!(dropped(&h).len(), 1);
}

#[test]
fn m11e_wg_give_gift_walks_when_the_hero_is_far() {
    let mut h = harness();
    let mut players = add_player(&mut h, Vec3::new(20.0, 64.0, 0.5), ItemId::AIR);
    make_hero(&mut players);
    let mut m = gift_memories();
    m.set(
        MemoryId::NearestVisiblePlayer,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::GiveGiftToHero(GiveGiftToHeroState::NEW);
    run_with(&mut h, &mut players, |cx| kind.start(cx, &mut m, 100));
    run_with(&mut h, &mut players, |cx| kind.tick(cx, &mut m, 200));
    assert!(dropped(&h).is_empty());
    assert_eq!(
        m.get(MemoryId::WalkTarget),
        Some(&MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Entity(EntityRef::Player(PLAYER), true),
            speed: 0.5,
            close_enough: 5,
        }))
    );
}

#[test]
fn m11e_wg_give_gift_stop_draws_the_next_interval_from_l() {
    let mut h = harness();
    let mut players = add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), ItemId::AIR);
    make_hero(&mut players);
    let mut m = gift_memories();
    m.set(
        MemoryId::NearestVisiblePlayer,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let mut kind = VillagerBehavior::GiveGiftToHero(GiveGiftToHeroState::NEW);
    let before = h.world.context().random.clone();
    let mut reference = before.clone();
    reference.next_int_bounded(GiveGiftToHeroState::TIME_BETWEEN_GIFTS_BOUND);
    run_with(&mut h, &mut players, |cx| kind.stop(cx, &mut m, 0));
    assert_eq!(h.world.context().random, reference, "nextInt(6001)");
    let VillagerBehavior::GiveGiftToHero(state) = &kind else {
        panic!("the gift variant");
    };
    assert!((600..=6600).contains(&state.time_until_next_gift));
    assert!(!m.has(MemoryId::InteractionTarget));
    assert!(!m.has(MemoryId::WalkTarget));
    assert!(!m.has(MemoryId::LookTarget));
}

#[test]
fn m11e_wg_give_gift_baby_and_unemployed_tables() {
    let mut h = harness();
    let mut players = add_player(&mut h, Vec3::new(1.0, 64.0, 0.5), ItemId::AIR);
    make_hero(&mut players);
    let mut m = gift_memories();
    m.set(
        MemoryId::NearestVisiblePlayer,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    // A baby drops the baby gift.
    h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24000);
    let mut kind = VillagerBehavior::GiveGiftToHero(GiveGiftToHeroState::NEW);
    run_with(&mut h, &mut players, |cx| kind.start(cx, &mut m, 100));
    run_with(&mut h, &mut players, |cx| kind.tick(cx, &mut m, 121));
    let thrown = dropped(&h);
    assert_eq!(thrown.len(), 1);
    assert_eq!(thrown[0].item().name(), "minecraft:poppy");
    // An adult without a profession drops the unemployed gift.
    h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = 0);
    let mut kind = VillagerBehavior::GiveGiftToHero(GiveGiftToHeroState::NEW);
    run_with(&mut h, &mut players, |cx| kind.start(cx, &mut m, 200));
    run_with(&mut h, &mut players, |cx| kind.tick(cx, &mut m, 221));
    let thrown = dropped(&h);
    assert_eq!(thrown.len(), 2);
    assert!(
        thrown
            .iter()
            .any(|stack| stack.item().name() == "minecraft:wheat_seeds"),
        "the unemployed gift: {thrown:?}"
    );
}

// =============================================================================================
// TradeWithVillager and the gossip exchange
// =============================================================================================

/// A partner villager with profession `profession` (if any), next to the main one.
fn add_partner(h: &mut Harness, profession: Option<&str>) -> i32 {
    let partner = h
        .world
        .add_mob("minecraft:villager", Vec3::new(1.5, 64.0, 0.5));
    if let Some(name) = profession {
        let id = villager::data::profession_id(name).unwrap();
        let Some(crate::entity::EntityKind::Mob(mob)) = h
            .world
            .context()
            .entities
            .get_mut(partner)
            .map(|e| &mut e.kind)
        else {
            panic!("not a mob");
        };
        villager::state_mut(mob).unwrap().data.profession = id;
    }
    partner
}

fn trade_memories(partner: i32) -> Memories {
    let mut m = memories(&[
        MemoryId::InteractionTarget,
        MemoryId::NearestVisibleLivingEntities,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::BreedTarget,
    ]);
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(EntityRef::Stored(partner)),
    );
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        visible(vec![EntityRef::Stored(partner)]),
    );
    m
}

fn partner_state_mut(h: &mut Harness, partner: i32, f: impl FnOnce(&mut villager::VillagerState)) {
    let Some(crate::entity::EntityKind::Mob(mob)) = h
        .world
        .context()
        .entities
        .get_mut(partner)
        .map(|e| &mut e.kind)
    else {
        panic!("not a mob");
    };
    f(villager::state_mut(mob).unwrap());
}

#[test]
fn m11e_wg_trade_with_villager_exchanges_gossip_once_per_cooldown() {
    use crate::village::gossip::{GossipContainer, GossipType};

    let mut h = harness();
    let partner = add_partner(&mut h, None);
    let mut m = trade_memories(partner);
    partner_state_mut(&mut h, partner, |state| {
        state.gossips = GossipContainer::new();
        state.gossips.add(7, GossipType::Trading, 25);
    });
    let mut kind = VillagerBehavior::TradeWithVillager(TradeWithVillagerState::NEW);
    h.run(|cx| kind.start(cx, &mut m, 0));
    // First exchange at 1200: both clocks start at zero.
    let mut reference = h.world.context().entity_random.clone();
    for _ in 0..10 {
        reference.next_int(25);
    }
    h.run(|cx| kind.tick(cx, &mut m, 1200));
    assert!(
        same_entity_random(&h.world.context().entity_random, &reference),
        "ten weighted samples"
    );
    let me = h.id;
    let mine = h.world.context_ref().entities.get(me).map(|e| &e.kind);
    let Some(crate::entity::EntityKind::Mob(mob)) = mine else {
        panic!("not a mob");
    };
    let state = villager::state(mob).unwrap();
    assert_eq!(state.gossips.value(7, GossipType::Trading), Some(5));
    assert_eq!(state.last_gossip_time, 1200);
    // Inside the cooldown nothing is drawn.
    let before = h.world.context().entity_random.clone();
    h.run(|cx| kind.tick(cx, &mut m, 1200));
    assert!(
        same_entity_random(&h.world.context().entity_random, &before),
        "cooldown"
    );
}

#[test]
fn m11e_wg_trade_with_villager_shares_food_and_trade_items() {
    let mut h = harness();
    let partner = add_partner(&mut h, Some("farmer"));
    let mut m = trade_memories(partner);
    let bread = ItemId::from_name("minecraft:bread").unwrap();
    let wheat = ItemId::from_name("minecraft:wheat").unwrap();
    with_villager(&mut h, |state| {
        state.inventory.add_item(ItemStack::of(bread, 40));
        state.inventory.add_item(ItemStack::of(wheat, 40));
    });
    let mut kind = VillagerBehavior::TradeWithVillager(TradeWithVillagerState::NEW);
    h.run(|cx| kind.start(cx, &mut m, 0));
    h.run(|cx| kind.tick(cx, &mut m, 1));
    let thrown = dropped(&h);
    assert_eq!(thrown.len(), 2, "food and the farmer's wanted item");
    assert_eq!(thrown[0].item(), bread);
    assert_eq!(thrown[0].count(), 20);
    assert_eq!(thrown[1].item(), wheat);
    assert_eq!(thrown[1].count(), 20);
}

#[test]
fn m11e_wg_trade_with_villager_farmer_keeps_wheat_above_half_a_stack() {
    let mut h = harness();
    let partner = add_partner(&mut h, None);
    let mut m = trade_memories(partner);
    let wheat = ItemId::from_name("minecraft:wheat").unwrap();
    with_villager(&mut h, |state| {
        state.data.profession = villager::data::profession_id("farmer").unwrap();
        state.inventory.add_item(ItemStack::of(wheat, 40));
    });
    let mut kind = VillagerBehavior::TradeWithVillager(TradeWithVillagerState::NEW);
    h.run(|cx| kind.start(cx, &mut m, 0));
    h.run(|cx| kind.tick(cx, &mut m, 1));
    let thrown = dropped(&h);
    assert_eq!(thrown.len(), 1);
    assert_eq!(thrown[0].item(), wheat);
    assert_eq!(thrown[0].count(), 20);
}

#[test]
fn m11e_wg_trade_with_villager_keeps_its_target_while_valid() {
    let mut h = harness();
    let partner = add_partner(&mut h, None);
    let mut m = trade_memories(partner);
    let mut kind = VillagerBehavior::TradeWithVillager(TradeWithVillagerState::NEW);
    assert!(h.run(|cx| kind.check_extra(cx, &mut m)));
    h.run(|cx| kind.stop(cx, &mut m, 0));
    assert!(
        !m.has(MemoryId::InteractionTarget),
        "stop forgets the target"
    );
    assert!(!h.run(|cx| kind.check_extra(cx, &mut m)));
}

// =============================================================================================
// InteractWith: the villager and breeding overloads
// =============================================================================================

fn interact_memories(target_memory: MemoryId, partner: i32) -> Memories {
    let mut m = memories(&[
        target_memory,
        MemoryId::LookTarget,
        MemoryId::WalkTarget,
        MemoryId::NearestVisibleLivingEntities,
    ]);
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        visible(vec![EntityRef::Stored(partner)]),
    );
    m
}

#[test]
fn m11e_wg_interact_with_villager_sets_the_interaction_target() {
    let mut h = harness();
    let partner = add_partner(&mut h, None);
    let mut m = interact_memories(MemoryId::InteractionTarget, partner);
    let mut node = InteractWith::node("minecraft:villager", 8, 0.5, 2);
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert_eq!(
        m.entity(MemoryId::InteractionTarget),
        Some(EntityRef::Stored(partner))
    );
    assert!(!m.has(MemoryId::BreedTarget));
}

#[test]
fn m11e_wg_interact_with_villager_breeds_only_a_willing_pair() {
    let mut h = harness();
    let partner = add_partner(&mut h, None);
    with_villager(&mut h, |state| state.food_level = 14);
    partner_state_mut(&mut h, partner, |state| state.food_level = 14);
    let mut m = interact_memories(MemoryId::BreedTarget, partner);
    let mut node = InteractWith::node_breeding("minecraft:villager", 8, 0.5, 2);
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert_eq!(
        m.entity(MemoryId::BreedTarget),
        Some(EntityRef::Stored(partner))
    );
    assert_eq!(
        m.get(MemoryId::LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(
            EntityRef::Stored(partner),
            true
        )))
    );
    assert_eq!(
        m.get(MemoryId::WalkTarget),
        Some(&MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Entity(EntityRef::Stored(partner), false),
            speed: 0.5,
            close_enough: 2,
        }))
    );
    // The target has no food: not willing.
    partner_state_mut(&mut h, partner, |state| state.food_level = 0);
    let mut m = interact_memories(MemoryId::BreedTarget, partner);
    let mut node = InteractWith::node_breeding("minecraft:villager", 8, 0.5, 2);
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::BreedTarget));
}
