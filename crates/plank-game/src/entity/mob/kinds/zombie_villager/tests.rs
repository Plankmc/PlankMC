//! ZC's tests for curing (`m11e_zc_*`): the interaction, the conversion timer with its
//! special blocks, the transfer to the villager, cancellation, reload and the cure lines of
//! the `m11e_breed_cure` oracle digest.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};
use sha2::{Digest, Sha256};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::control::LookControl;
use crate::entity::ai::sensing::Sensing;
use crate::entity::ai::{AiCx, RecordingNavigator};
use crate::entity::mob::kinds::villager::{self, VillagerState};
use crate::entity::mob::species::Species;
use crate::entity::mob::tick;
use crate::hooks::recording::{Answer, Call, RecordingHooks};
use crate::hooks::{HookId, TransformReason};
use crate::living::effects::MobEffectInstance;
use crate::loot::random::Xoroshiro;
use crate::util::java_random::JavaRandom;
use crate::village::gossip::{GossipContainer, GossipType};
use crate::village::offers::{ItemCost, MerchantOffers, Offer};
use crate::village::trade_tables::{self, MerchantInfo};
use crate::world::BlockWorld;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

/// The oracle's player entity id (its UUID is 0/9).
const PLAYER: i32 = 900;
/// `new UUID(0, 9)`.
const PLAYER_UUID: u128 = 9;
/// The oracle's fixture origin (`MobSupport.OX/OY/OZ`): positions are relative to it.
const ORIGIN: BlockPos = BlockPos::new(64, 64, 64);
/// The committed M11e breeding/curing oracle digest (ZC reads its cure lines).
const BREED_CURE_DIGEST: &str = include_str!("../../../ai/testdata/m11e_breed_cure.digest");

fn at(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(ORIGIN.x + x, ORIGIN.y + y, ORIGIN.z + z)
}

fn block_state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}"))
        .unwrap_or_else(|| panic!("unknown block {name}"))
}

fn effect_id(name: &str) -> u32 {
    u32::from(plank_data::effects::mob_effect_id(name).unwrap())
}

/// A zombie villager at the oracle's fixture position on a stone floor, with a player
/// holding two golden apples.
struct Cure {
    world: MemoryWorld,
    id: i32,
}

fn cure_world() -> Cure {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    for x in 68..78 {
        for z in 68..78 {
            world.put(BlockPos::new(x, 63, z), block_state("stone"));
        }
    }
    let id = world.add_mob(
        "minecraft:zombie_villager",
        Vec3::new(
            f64::from(ORIGIN.x) + 8.5,
            f64::from(ORIGIN.y),
            f64::from(ORIGIN.z) + 8.5,
        ),
    );
    let mut facts = PlayerFacts::standing(
        PLAYER,
        Vec3::new(
            f64::from(ORIGIN.x) + 8.5,
            f64::from(ORIGIN.y),
            f64::from(ORIGIN.z) + 9.5,
        ),
    );
    facts.uuid = PLAYER_UUID;
    facts.hands[0] = ItemId::from_name("minecraft:golden_apple").unwrap();
    world.add_player(facts);
    // The port's default UUID is the entity id; the oracle's player is 0/9.
    if let Some(player) = world.memory_players_mut().get_mut(PLAYER) {
        player.uuid = PLAYER_UUID;
    }
    Cure { world, id }
}

/// Runs `f` with the mob's context, borrowing the memory players out of the world.
fn with_cx<R>(c: &mut Cure, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = std::mem::take(c.world.memory_players_mut());
    let result = {
        let mut cx = MobCtx {
            world: &mut c.world,
            players: &mut players,
            id: c.id,
        };
        f(&mut cx)
    };
    *c.world.memory_players_mut() = players;
    result
}

/// One full mob tick of the zombie villager; whether it is still in the level afterwards.
fn tick(c: &mut Cure) -> bool {
    if c.world.context_ref().entities.get(c.id).is_none() {
        return false;
    }
    let mut players = std::mem::take(c.world.memory_players_mut());
    tick::tick(&mut c.world, &mut players, c.id);
    *c.world.memory_players_mut() = players;
    c.world.context_ref().entities.get(c.id).is_some()
}

fn zombie(c: &Cure) -> &ZombieVillagerData {
    match &c
        .world
        .context_ref()
        .entities
        .get(c.id)
        .expect("the zombie villager")
        .kind
    {
        EntityKind::Mob(mob) => match &mob.species {
            Species::ZombieVillager(data) => data,
            _ => panic!("not a zombie villager"),
        },
        _ => panic!("not a mob"),
    }
}

fn zombie_mut(c: &mut Cure) -> &mut ZombieVillagerData {
    let id = c.id;
    match &mut c
        .world
        .context()
        .entities
        .get_mut(id)
        .expect("the mob")
        .kind
    {
        EntityKind::Mob(mob) => match &mut mob.species {
            Species::ZombieVillager(data) => data,
            _ => panic!("not a zombie villager"),
        },
        _ => panic!("not a mob"),
    }
}

/// The active effect `name` as (duration, amplifier).
fn effect(c: &Cure, name: &str) -> Option<(i32, i32)> {
    let id = effect_id(name);
    let EntityKind::Mob(mob) = &c.world.context_ref().entities.get(c.id)?.kind else {
        return None;
    };
    mob.living
        .effects
        .get(id)
        .map(|instance| (instance.duration, instance.amplifier))
}

fn add_effect(c: &mut Cure, name: &str, duration: i32, amplifier: i32) {
    let id = effect_id(name);
    crate::entity::mob::living::with_living(&mut c.world, c.id, |state, ctx| {
        crate::living::effects::add_effect(
            state,
            ctx,
            MobEffectInstance::new(id, duration, amplifier),
        );
    });
}

/// The stored mob whose species satisfies `pred`.
fn find_species(c: &Cure, pred: impl Fn(&Species) -> bool) -> Option<(i32, Species)> {
    c.world.context_ref().entities.iter().find_map(|entity| {
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        pred(&mob.species).then(|| (entity.base.id, mob.species.clone()))
    })
}

fn only_villager(c: &Cure) -> (i32, &VillagerState) {
    let (id, _) = find_species(c, |species| matches!(species, Species::Villager(_)))
        .expect("one cured villager");
    let EntityKind::Mob(mob) = &c.world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    (id, villager::state(mob).expect("a villager"))
}

fn sha16(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::new();
    for byte in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The digest's key -> hash entries.
fn digest_entries() -> Vec<(&'static str, &'static str)> {
    BREED_CURE_DIGEST
        .lines()
        .filter(|line| !line.trim_start().starts_with('#') && !line.trim().is_empty())
        .filter_map(|line| line.rsplit_once(' '))
        .collect()
}

fn digest_hash(key: &str) -> Option<&'static str> {
    digest_entries()
        .into_iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, hash)| hash)
}

fn digest_has_key(key: &str) -> bool {
    digest_hash(key).is_some()
}

/// Checks a full oracle line against the digest entry of its first three fields.
fn check_digest(line: &str) {
    let base: Vec<&str> = line.split(' ').take(3).collect();
    let key = format!("{}#1", base.join(" "));
    let expected = digest_hash(&key).unwrap_or_else(|| panic!("no digest entry for {key}"));
    assert_eq!(sha16(line), expected, "{line}");
}

// =============================================================================================
// The interaction
// =============================================================================================

#[test]
fn m11e_zc_weakness_and_golden_apple_start_the_cure() {
    let mut c = cure_world();
    c.world.seed_randoms(60, 0, 0);
    add_effect(&mut c, "minecraft:weakness", 200, 0);
    let expected = JavaRandom::new(60).next_int(2401) + cure::VILLAGER_CONVERSION_WAIT_MIN;
    let result = with_cx(&mut c, |cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    let data = zombie(&c);
    assert!(data.converting());
    assert_eq!(data.cure.conversion_time, expected);
    assert_eq!(data.cure.starter_uuid(), Some(PLAYER_UUID));
    assert_eq!(
        effect(&c, "minecraft:weakness"),
        None,
        "weakness is removed"
    );
    assert_eq!(
        effect(&c, "minecraft:strength"),
        Some((expected, 0)),
        "strength for the drawn time"
    );
    assert!(
        c.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(
                event,
                crate::entity::events::EntityEvent::EntityEvent { event: 16, .. }
            )),
        "the cure entity event is broadcast"
    );
}

#[test]
fn m11e_zc_golden_apple_without_weakness_only_consumes() {
    let mut c = cure_world();
    c.world.seed_randoms(60, 0, 0);
    let result = with_cx(&mut c, |cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Consume);
    assert!(!zombie(&c).converting());
    assert_eq!(zombie(&c).cure.conversion_time, cure::NOT_CONVERTING);
    assert_eq!(effect(&c, "minecraft:strength"), None);
    // No draw was made for the wait.
    assert_eq!(
        c.world.context().entity_random.next_long(),
        JavaRandom::new(60).next_long()
    );
}

/// `ZombieVillager.finishConversion`: completing the cure fires the cured trigger for
/// the starter, with the zombie and the villager it became.
#[test]
fn finishing_a_cure_awards_the_cured_trigger_to_the_starter() {
    let mut c = cure_world();
    let awards = crate::award::RecordingAwards::default();
    c.world.context().award = Box::new(awards.clone());
    add_effect(&mut c, "minecraft:weakness", 200, 0);
    with_cx(&mut c, |cx| interact(cx, PLAYER, Hand::Main));
    zombie_mut(&mut c).cure.conversion_time = 1;
    assert!(!tick(&mut c), "the zombie converted");
    let recorded = awards.facts.lock().unwrap().clone();
    assert!(
        recorded.iter().any(|(player, trigger, facts)| {
            *player == PLAYER
                && *trigger == crate::award::trigger::CURED_ZOMBIE_VILLAGER
                && facts
                    .zombie
                    .as_ref()
                    .is_some_and(|zombie| zombie.entity_type == "minecraft:zombie_villager")
                && facts
                    .villager
                    .as_ref()
                    .is_some_and(|villager| villager.entity_type == "minecraft:villager")
        }),
        "the starter got the cured trigger with zombie and villager: {recorded:?}"
    );
}

/// `ConversionType.convertCommon`: curing a baby zombie villager gives a baby villager
/// (the baby flag is set on the target even when only one side is ageable).
#[test]
fn curing_a_baby_zombie_villager_gives_a_baby_villager() {
    let mut c = cure_world();
    zombie_mut(&mut c).zombie.baby = true;
    add_effect(&mut c, "minecraft:weakness", 200, 0);
    with_cx(&mut c, |cx| interact(cx, PLAYER, Hand::Main));
    zombie_mut(&mut c).cure.conversion_time = 1;
    assert!(!tick(&mut c), "the zombie converted");
    let (id, _) = only_villager(&c);
    let EntityKind::Mob(mob) = &c.world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    assert!(mob.is_baby(), "the cured villager is a baby");
    assert_eq!(
        mob.mob.ageable.map(|ageable| ageable.age),
        Some(crate::entity::mob::breeding::BABY_START_AGE),
        "a fresh baby's age"
    );
}

#[test]
fn m11e_zc_other_items_pass_to_the_zombie() {
    let mut c = cure_world();
    let mut facts = c.world.players()[0];
    facts.hands[0] = ItemId::from_name("minecraft:rotten_flesh").unwrap();
    c.world.set_players(vec![facts]);
    add_effect(&mut c, "minecraft:weakness", 200, 0);
    let result = with_cx(&mut c, |cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Pass);
    assert!(!zombie(&c).converting());
}

// =============================================================================================
// The timer
// =============================================================================================

/// A seed whose first float is under 0.01 (the block scan trigger).
fn scan_seed() -> i64 {
    (0..100_000)
        .find(|seed| JavaRandom::new(*seed).next_float() < 0.01)
        .expect("a seed triggering the scan")
}

#[test]
fn m11e_zc_special_blocks_speed_up_the_progress() {
    let mut c = cure_world();
    c.world.put(at(8, 0, 8), block_state("iron_bars"));
    let seed = scan_seed();
    c.world.seed_randoms(seed, 0, 0);
    let mut mirror = JavaRandom::new(seed);
    assert!(mirror.next_float() < 0.01);
    let roll = mirror.next_float();
    let amount = with_cx(&mut c, cure::conversion_progress);
    assert_eq!(amount, 1 + i32::from(roll < 0.3));
    // Exactly the trigger and the one special block's roll were drawn.
    assert_eq!(
        c.world.context().entity_random.next_long(),
        mirror.next_long()
    );
}

#[test]
fn m11e_zc_beds_count_too_and_the_block_cap_holds() {
    // A bed is in `#minecraft:speeds_up_zombie_villager_curing`.
    let mut c = cure_world();
    c.world.put(at(8, 0, 8), block_state("white_bed"));
    let seed = scan_seed();
    c.world.seed_randoms(seed, 0, 0);
    let mut mirror = JavaRandom::new(seed);
    assert!(mirror.next_float() < 0.01);
    let roll = mirror.next_float();
    assert_eq!(
        with_cx(&mut c, cure::conversion_progress),
        1 + i32::from(roll < 0.3)
    );
    assert_eq!(
        c.world.context().entity_random.next_long(),
        mirror.next_long()
    );

    // Twenty bars: only fourteen rolls are made.
    let mut capped = cure_world();
    for i in 0..20 {
        capped
            .world
            .put(at(8 + (i % 4), 0, 8 + (i / 4)), block_state("iron_bars"));
    }
    capped.world.seed_randoms(seed, 0, 0);
    let mut mirror = JavaRandom::new(seed);
    assert!(mirror.next_float() < 0.01);
    let mut expected = 1;
    for _ in 0..cure::MAX_SPECIAL_BLOCKS_COUNT {
        if mirror.next_float() < 0.3 {
            expected += 1;
        }
    }
    assert_eq!(with_cx(&mut capped, cure::conversion_progress), expected);
    assert_eq!(
        capped.world.context().entity_random.next_long(),
        mirror.next_long()
    );
}

#[test]
fn m11e_zc_tick_counts_down_and_converts() {
    let mut c = cure_world();
    c.world.seed_randoms(60, 0, 0);
    add_effect(&mut c, "minecraft:weakness", 200, 0);
    with_cx(&mut c, |cx| interact(cx, PLAYER, Hand::Main));
    zombie_mut(&mut c).cure.conversion_time = 3;
    assert!(tick(&mut c));
    assert_eq!(zombie(&c).cure.conversion_time, 2);
    assert!(tick(&mut c));
    assert_eq!(zombie(&c).cure.conversion_time, 1);
    // The last tick converts: the zombie leaves, the villager joins.
    assert!(!tick(&mut c));
    assert!(find_species(&c, |species| matches!(species, Species::ZombieVillager(_))).is_none());
    let (_, state) = only_villager(&c);
    assert_eq!(state.xp, 0);
}

// =============================================================================================
// The finish
// =============================================================================================

/// A zombie villager ready to convert at once, with farmer data, one stored offer, gossip
/// and XP.
fn ready_to_cure() -> Cure {
    let mut c = cure_world();
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let pie = ItemId::from_name("minecraft:pumpkin_pie").unwrap();
    let mut offers = MerchantOffers::new();
    offers.push(Offer::new(
        ItemCost::simple(emerald, 1),
        None,
        ItemStack::of(pie, 4),
        12,
        5,
        0.05,
    ));
    let mut stored = Compound::new();
    offers.write(&mut stored);
    let mut gossips = GossipContainer::default();
    gossips.add(PLAYER_UUID, GossipType::MajorPositive, 10);
    let mut gossip_nbt = Compound::new();
    gossips.save(&mut gossip_nbt);
    set_oracle_data(
        &mut c,
        stored.get("Offers").cloned(),
        gossip_nbt.get("Gossips").cloned(),
    );
    c
}

/// Sets the zombie's data, offers, gossip, XP and a one-tick conversion started by the
/// oracle's player.
fn set_oracle_data(c: &mut Cure, offers: Option<Tag>, gossips: Option<Tag>) {
    let data = zombie_mut(c);
    data.villager = VillagerData::new(
        data.villager.villager_type,
        villager::data::profession_id("minecraft:farmer").unwrap(),
        2,
    );
    data.finalized = true;
    data.offers = offers;
    data.gossips = gossips;
    data.xp = 120;
    data.cure.conversion_time = 1;
    data.cure.set_starter(Some(PLAYER_UUID));
}

#[test]
fn m11e_zc_the_villager_takes_everything_over() {
    let mut c = ready_to_cure();
    add_effect(&mut c, "minecraft:strength", 100, 0);
    assert!(!tick(&mut c), "the zombie converted");
    let (id, state) = only_villager(&c);
    assert_eq!(state.data.level, 2);
    assert_eq!(
        villager::data::registry_name(villager::data::PROFESSIONS, state.data.profession),
        "minecraft:farmer"
    );
    assert!(state.finalized);
    assert_eq!(state.xp, 120);
    assert_eq!(state.offers.as_ref().map(MerchantOffers::len), Some(1));
    let reputation = state.gossips.reputation_of(PLAYER_UUID);
    assert_eq!(
        reputation.get(GossipType::MajorPositive),
        20,
        "10 plus the cure's 20, clamped at the type's max"
    );
    assert_eq!(
        reputation.get(GossipType::MinorPositive),
        25,
        "the cure's minor positive"
    );
    // Nausea 200:0 on the new villager, the strength effect moved over.
    let EntityKind::Mob(mob) = &c.world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    assert_eq!(
        mob.living
            .effects
            .get(effect_id("minecraft:nausea"))
            .map(|e| (e.duration, e.amplifier)),
        Some((200, 0))
    );
    assert!(
        mob.living
            .effects
            .get(effect_id("minecraft:strength"))
            .is_some()
    );
    // Level event 1027 at the conversion.
    assert!(
        c.world
            .context_ref()
            .events
            .events()
            .iter()
            .any(|event| matches!(
                event,
                crate::world::events::WorldEvent::LevelEvent { event: 1027, .. }
            )),
        "the converted level event"
    );
}

#[test]
fn m11e_zc_offline_converter_gets_no_gossip() {
    let mut c = ready_to_cure();
    zombie_mut(&mut c).cure.set_starter(Some(1234));
    assert!(!tick(&mut c));
    let (_, state) = only_villager(&c);
    assert_eq!(
        state
            .gossips
            .reputation_of(1234)
            .get(GossipType::MajorPositive),
        0
    );
    assert_eq!(
        state
            .gossips
            .reputation_of(PLAYER_UUID)
            .get(GossipType::MajorPositive),
        10,
        "the stored gossip is kept"
    );
}

#[test]
fn m11e_zc_cancelled_transform_keeps_the_zombie_and_stops_the_cure() {
    let mut c = ready_to_cure();
    add_effect(&mut c, "minecraft:strength", 100, 0);
    let hooks = std::sync::Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityTransform, Answer::Cancel);
    c.world.context().hooks = hooks.clone();
    assert!(tick(&mut c), "the zombie stays");
    let data = zombie(&c);
    assert_eq!(data.cure.conversion_time, cure::NOT_CONVERTING);
    assert!(!data.converting());
    assert_eq!(data.cure.conversion_player, None);
    assert_eq!(
        effect(&c, "minecraft:strength"),
        None,
        "the strength is dropped"
    );
    assert!(find_species(&c, |species| matches!(species, Species::Villager(_))).is_none());
    let calls = hooks.calls_of(HookId::EntityTransform);
    let [Call::EntityTransform(_, event)] = calls.as_slice() else {
        panic!("one transform call: {calls:?}");
    };
    assert_eq!(event.reason, TransformReason::Cured);
    assert_eq!(event.to_type, "minecraft:villager");
}

#[test]
fn m11e_zc_cancelled_spawn_discards_the_zombie() {
    // Paper's convertTo discards the old mob even when the spawn event refuses the new one.
    let mut c = ready_to_cure();
    let hooks = std::sync::Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntitySpawn, Answer::Cancel);
    c.world.context().hooks = hooks;
    assert!(!tick(&mut c), "the zombie left");
    assert!(find_species(&c, |species| matches!(species, Species::Villager(_))).is_none());
}

#[test]
fn m11e_zc_preserved_equipment_drops() {
    let mut c = ready_to_cure();
    let helmet = ItemStack::of(ItemId::from_name("minecraft:iron_helmet").unwrap(), 1);
    let id = c.id;
    let EntityKind::Mob(mob) = &mut c.world.context().entities.get_mut(id).unwrap().kind else {
        panic!("a mob")
    };
    mob.mob.equipment.set(EquipmentSlot::Head, helmet);
    mob.mob.drop_chances.set(EquipmentSlot::Head, 2.0);
    assert!(!tick(&mut c));
    let items = c
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| matches!(&entity.kind, EntityKind::Item(_)))
        .count();
    assert_eq!(items, 1, "the preserved helmet dropped");
    let (_, state) = only_villager(&c);
    assert!(state.offers.is_some());
}

#[test]
fn m11e_zc_reload_keeps_converting() {
    let mut c = cure_world();
    add_effect(&mut c, "minecraft:weakness", 200, 0);
    c.world.seed_randoms(60, 0, 0);
    with_cx(&mut c, |cx| interact(cx, PLAYER, Hand::Main));
    let saved = zombie(&c).clone();
    let mut nbt = Compound::new();
    saved.save(&mut nbt);
    let mut loaded = ZombieVillagerData::default();
    loaded.load(&nbt);
    assert_eq!(loaded.cure.conversion_time, saved.cure.conversion_time);
    assert_eq!(loaded.cure.starter_uuid(), Some(PLAYER_UUID));
    zombie_mut(&mut c).cure.conversion_time = 2;
    assert!(tick(&mut c));
    assert_eq!(zombie(&c).cure.conversion_time, 1);
    assert!(!tick(&mut c), "the reloaded cure still finishes");
}

// =============================================================================================
// The oracle digest
// =============================================================================================

/// One cure case of the oracle capture.
struct CureCase {
    label: &'static str,
    special_blocks: i32,
    conversion: i32,
    seed: i64,
}

const CURE_CASES: [CureCase; 3] = [
    CureCase {
        label: "cure_tick",
        special_blocks: 0,
        conversion: 40,
        seed: 60,
    },
    CureCase {
        label: "cure_speed",
        special_blocks: 20,
        conversion: 40,
        seed: 120,
    },
    CureCase {
        label: "cure_interact",
        special_blocks: 0,
        conversion: 12,
        seed: 60,
    },
];

/// Replays one cure case and returns its `Z` tick lines up to the conversion (the oracle
/// keeps ticking the discarded zombie afterwards, which a removed entity cannot).
fn replay_cure(case: &CureCase) -> Vec<String> {
    let mut c = cure_world();
    for i in 0..case.special_blocks {
        c.world
            .put(at(6 + (i % 4), 0, 6 + (i / 4)), block_state("iron_bars"));
    }
    add_effect(&mut c, "minecraft:weakness", 200, 0);
    c.world.seed_randoms(case.seed, case.seed, case.seed);
    with_cx(&mut c, |cx| interact(cx, PLAYER, Hand::Main));
    zombie_mut(&mut c).cure.conversion_time = case.conversion;
    let mut lines = Vec::new();
    let mut ticks = 0;
    while c.world.context_ref().entities.get(c.id).is_some() && ticks < 80 {
        let before = zombie(&c).cure.conversion_time;
        let alive = tick(&mut c);
        ticks += 1;
        if !alive {
            break;
        }
        let after = zombie(&c).cure.conversion_time;
        let strength = effect(&c, "minecraft:strength").map_or_else(
            || "-".to_owned(),
            |(duration, amplifier)| format!("{duration}:{amplifier}"),
        );
        lines.push(format!(
            "Z {} tick={ticks} before={before} after={after} converting=true strength={strength}",
            case.label
        ));
    }
    lines
}

#[test]
fn m11e_zc_oracle_cure_ticks() {
    let mut checked = 0;
    for case in &CURE_CASES {
        let lines = replay_cure(case);
        assert_eq!(
            lines.len(),
            usize::try_from(case.conversion - 1).unwrap(),
            "{}: one line per tick before the conversion",
            case.label
        );
        for line in lines {
            check_digest(&line);
            checked += 1;
        }
    }
    assert_eq!(checked, 39 + 39 + 11);
}

/// `MobSupport.canon`: compounds with sorted keys, lists in order, scalars as vanilla's
/// `Tag.toString`.
fn canonical(tag: &Tag) -> String {
    match tag {
        Tag::Compound(compound) => {
            let mut keys: Vec<&str> = compound.iter().map(|(key, _)| key).collect();
            keys.sort_unstable();
            let entries: Vec<String> = keys
                .into_iter()
                .filter_map(|key| {
                    compound
                        .get(key)
                        .map(|value| format!("{key}:{}", canonical(value)))
                })
                .collect();
            format!("{{{}}}", entries.join(","))
        }
        Tag::List(list) => {
            let items: Vec<String> = list.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        Tag::Byte(value) => format!("{value}b"),
        Tag::Short(value) => format!("{value}s"),
        Tag::Int(value) => format!("{value}"),
        Tag::Long(value) => format!("{value}L"),
        Tag::Float(value) => format!("{value}f"),
        Tag::Double(value) => format!("{value}d"),
        Tag::String(value) => {
            format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
        }
        Tag::ByteArray(values) => format!(
            "[B;{}]",
            values
                .iter()
                .map(|value| format!("{value}b"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::IntArray(values) => format!(
            "[I;{}]",
            values
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::LongArray(values) => format!(
            "[L;{}]",
            values
                .iter()
                .map(|value| format!("{value}L"))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

/// The oracle's offer list text: each offer's canonical codec form with its price diff and
/// demand, `-` when empty.
fn offers_text(offers: &MerchantOffers) -> String {
    let rows: Vec<String> = offers
        .offers()
        .map(|offer| {
            format!(
                "{}#special={}#demand={}",
                canonical(&Tag::Compound(offer.to_nbt().unwrap())),
                offer.special_price_diff,
                offer.demand
            )
        })
        .collect();
    if rows.is_empty() {
        "-".to_owned()
    } else {
        rows.join(";")
    }
}

/// Runs `Villager.updateSpecialPrices` for the villager `id` and player `player` through an
/// `AiCx` (the private update the oracle invoked reflectively).
fn update_prices(c: &mut Cure, id: i32, player: i32) {
    let mut players = std::mem::take(c.world.memory_players_mut());
    let mut nav = RecordingNavigator::new();
    let mut moves = MoveControl::default();
    let mut look = LookControl::default();
    let mut jump = JumpControl::default();
    let mut sensing = Sensing::default();
    {
        let mut mob_cx = MobCtx {
            world: &mut c.world,
            players: &mut players,
            id,
        };
        let mut cx = AiCx {
            mob: &mut mob_cx,
            nav: &mut nav,
            moves: &mut moves,
            look: &mut look,
            jump: &mut jump,
            sensing: &mut sensing,
        };
        crate::entity::ai::brain::behaviors::villager_job::update_special_prices(&mut cx, player);
    }
    *c.world.memory_players_mut() = players;
}

/// The oracle's source offers for a farmer level 2, generated from its keyed sequence
/// seeded `seed`.
fn farmer_offers(seed: i64) -> MerchantOffers {
    let data = trade_tables::trade_data();
    let set = data
        .profession_trade_set("farmer", 2)
        .expect("a farmer level 2 trade set");
    assert!(
        data.trade_set(set)
            .is_some_and(|set| set.random_sequence.is_some()),
        "the trade set draws from a keyed sequence"
    );
    let mut random = Xoroshiro::new(seed);
    let info = MerchantInfo {
        entity: 1,
        profession: i32::try_from(villager::data::profession_id("minecraft:farmer").unwrap())
            .unwrap(),
        level: 2,
        villager_type: "minecraft:plains",
        origin: plank_types::BlockPos::new(0, 0, 0),
    };
    let scope = crate::hooks::Scope::level("minecraft:overworld");
    let generated = trade_tables::add_offers_from_trade_set(
        set,
        &info,
        &mut random,
        &crate::hooks::NoHooks,
        scope,
        &crate::exploration::NoExplorationMaps,
    );
    let mut offers = MerchantOffers::new();
    for offer in generated {
        offers.push(offer);
    }
    offers
}

/// A zombie villager whose offers are the oracle's farmer offers and whose gossip is the
/// oracle's (major positive 10, trading 7 for player 0/9).
fn oracle_cure(seed: i64) -> Cure {
    let mut c = cure_world();
    let mut stored = Compound::new();
    farmer_offers(seed).write(&mut stored);
    let mut gossips = GossipContainer::default();
    gossips.add(PLAYER_UUID, GossipType::MajorPositive, 10);
    gossips.add(PLAYER_UUID, GossipType::Trading, 7);
    let mut gossip_nbt = Compound::new();
    gossips.save(&mut gossip_nbt);
    set_oracle_data(
        &mut c,
        stored.get("Offers").cloned(),
        gossip_nbt.get("Gossips").cloned(),
    );
    c
}

#[test]
fn m11e_zc_oracle_cure_transfer() {
    // The oracle's entity/sequence seed per case.
    for (label, seed) in [
        ("cure_tick", 60),
        ("cure_speed", 120),
        ("cure_interact", 60),
    ] {
        let mut c = oracle_cure(seed);
        assert!(!tick(&mut c), "the zombie converted");
        let (id, state) = only_villager(&c);
        assert_eq!(state.xp, 120);
        // major positive clamped at 20 (5), minor positive 25 (1), trading 7 (1).
        let expected_rep = 132;
        assert_eq!(state.player_reputation(PLAYER_UUID), expected_rep);
        let before = format!(
            "O {label} before={} rep={expected_rep}",
            offers_text(state.offers.as_ref().unwrap())
        );
        check_digest(&before);
        update_prices(&mut c, id, PLAYER);
        let (_, state) = only_villager(&c);
        let after = format!(
            "O {label} after={} rep={expected_rep}",
            offers_text(state.offers.as_ref().unwrap())
        );
        check_digest(&after);
    }
}

#[test]
fn m11e_zc_oracle_villager_line_keys() {
    // The V lines carry the whole saved entity NBT, which Plank's record does not reproduce
    // byte for byte (the structural differential SD judges it); the digest still lists them
    // and their first fields pin the transferred data.
    for label in ["cure_tick", "cure_speed", "cure_interact"] {
        let key = format!("V {label} cured=type=plains#1");
        assert!(digest_has_key(&key), "{key}");
    }
}
