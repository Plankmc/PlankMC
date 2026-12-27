//! PG's tests (`m11c1_pg`): the piglin and brute sensors, the gold rule, admiring, bartering,
//! food, babies riding hoglins, zombification, the brute's home, and the oracle lines (mob
//! data, bartering, conversion and the piglin's idle trace).

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    reason = "test data"
)]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::super::super::species::Species;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::activity::Activity;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue, NearestVisible};
use crate::entity::ai::brain::sensors;
use crate::entity::ai::oracle_c1;
use crate::entity::ai::path::fixture::{self, sha16};
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::{Mob, MobCtx};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::SpawnReason;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(&format!("minecraft:{name}")).unwrap()
}

fn mob_in(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn brain_of(world: &mut MemoryWorld, id: i32) -> &mut Brain {
    mob_in(world, id)
        .ai
        .as_deref_mut()
        .and_then(|ai| ai.brain.as_deref_mut())
        .unwrap()
}

fn memories(ids: &[MemoryId]) -> Memories {
    let mut memories = Memories::default();
    for &id in ids {
        memories.register(id);
    }
    memories
}

fn state(name: &str) -> u16 {
    crate::entity::nbt::parse_state(name).unwrap()
}

fn floor(world: &mut MemoryWorld) {
    let stone = state("minecraft:stone");
    for x in -24..24 {
        for z in -24..24 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
}

fn with_cx<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    f(&mut cx)
}

/// Adds an item entity of `stack` at `pos` without a pickup delay.
fn drop_item(world: &mut MemoryWorld, stack: ItemStack, pos: Vec3) -> i32 {
    use crate::entity::item::{SpawnSpec, new_entity};
    let id = world.context_ref().entity_ids.next();
    let spec = SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion: [0.0, 0.0, 0.0],
        pickup_delay: 0,
        thrower: None,
    };
    crate::entity::add_fresh_entity(
        world,
        new_entity(id, u128::from(id.cast_unsigned()), stack, &spec, 0.0),
    )
}

fn items_of(world: &MemoryWorld) -> Vec<(i32, ItemStack, Option<u128>)> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(item) if e.base.is_alive() => {
                Some((e.base.id, item.stack().clone(), item.thrower))
            }
            _ => None,
        })
        .collect()
}

/// Runs the piglin's pickup of `item_entity` with its AI detached, as `aiStep` does.
fn pick_up(world: &mut MemoryWorld, id: i32, item_entity: i32) {
    let mut ai = mob_in(world, id).ai.take().unwrap();
    with_cx(world, id, |cx| {
        super::pick_up_item(cx, Some(&mut ai), item_entity);
    });
    mob_in(world, id).ai = Some(ai);
}

// =============================================================================================
// Sensors and the gold rule
// =============================================================================================

#[test]
fn m11c1_pg_piglin_and_brute_sensors() {
    let mut h = Harness::new("minecraft:piglin", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 2;
    let mut gold = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    gold.armor[3] = item("golden_helmet");
    h.world.add_player(gold);
    let mut plain = PlayerFacts::standing(PLAYER + 1, Vec3::new(4.5, 64.0, 0.5));
    plain.hands[0] = item("gold_ingot");
    h.world.add_player(plain);
    let campfire = state("minecraft:soul_campfire[lit=true]");
    h.world.put(BlockPos::new(3, 64, 3), campfire);
    let adult_hoglin = h
        .world
        .add_mob("minecraft:hoglin", Vec3::new(1.5, 64.0, 1.5));
    let baby_hoglin = h
        .world
        .add_mob("minecraft:hoglin", Vec3::new(2.5, 64.0, 2.5));
    mob_in(&mut h.world, baby_hoglin)
        .mob
        .ageable
        .as_mut()
        .unwrap()
        .age = -24000;
    let piglin = h
        .world
        .add_mob("minecraft:piglin", Vec3::new(3.5, 64.0, 2.5));
    let brute = h
        .world
        .add_mob("minecraft:piglin_brute", Vec3::new(5.5, 64.0, 2.5));
    let zombified = h
        .world
        .add_mob("minecraft:zombified_piglin", Vec3::new(6.5, 64.0, 0.5));
    let wither = h
        .world
        .add_mob("minecraft:wither_skeleton", Vec3::new(7.5, 64.0, 0.5));
    let order = [
        EntityRef::Stored(adult_hoglin),
        EntityRef::Player(PLAYER),
        EntityRef::Stored(baby_hoglin),
        EntityRef::Stored(piglin),
        EntityRef::Player(PLAYER + 1),
        EntityRef::Stored(brute),
        EntityRef::Stored(zombified),
        EntityRef::Stored(wither),
    ];
    let mut m = memories(sensors::piglin::REQUIRES);
    m.register(MemoryId::AttackTarget);
    // The brain registers it through `avoidZombified`.
    m.register(MemoryId::NearestVisibleZombified);
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(order.to_vec())),
    );
    m.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(order.to_vec()),
    );
    h.run(|cx| sensors::piglin::scan(cx, &mut m));
    let mut probe = m.clone();
    let seen: Vec<_> = h
        .run(|cx| probe.find_all_visible(cx, &mut |_| true))
        .iter()
        .map(|f| (f.entity, f.type_id))
        .collect();
    assert_eq!(seen.len(), order.len(), "visible: {seen:?}");
    assert_eq!(
        m.pos(MemoryId::NearestRepellent),
        Some(BlockPos::new(3, 64, 3))
    );
    assert_eq!(
        m.entity(MemoryId::NearestVisibleHuntableHoglin),
        Some(EntityRef::Stored(adult_hoglin))
    );
    assert_eq!(
        m.entity(MemoryId::NearestVisibleBabyHoglin),
        Some(EntityRef::Stored(baby_hoglin))
    );
    assert_eq!(m.int(MemoryId::VisibleAdultHoglinCount), Some(1));
    assert_eq!(
        m.entities(MemoryId::NearestVisibleAdultPiglins),
        [EntityRef::Stored(piglin), EntityRef::Stored(brute)]
    );
    assert_eq!(m.int(MemoryId::VisibleAdultPiglinCount), Some(2));
    assert_eq!(
        m.entities(MemoryId::NearbyAdultPiglins),
        [EntityRef::Stored(piglin), EntityRef::Stored(brute)]
    );
    // The gold rule: the player wearing a golden helmet is not a target; the other is, and
    // holds a loved item.
    assert_eq!(
        m.entity(MemoryId::NearestTargetablePlayerNotWearingGold),
        Some(EntityRef::Player(PLAYER + 1))
    );
    assert_eq!(
        m.entity(MemoryId::NearestPlayerHoldingWantedItem),
        Some(EntityRef::Player(PLAYER + 1))
    );
    // The zombified piglin comes before the wither skeleton (the nemesis).
    assert_eq!(
        m.entity(MemoryId::NearestVisibleZombified),
        Some(EntityRef::Stored(zombified))
    );
    assert_eq!(
        m.entity(MemoryId::NearestVisibleNemesis),
        Some(EntityRef::Stored(wither))
    );
    // An unlit soul campfire repels nothing.
    h.world.put(
        BlockPos::new(3, 64, 3),
        state("minecraft:soul_campfire[lit=false]"),
    );
    h.run(|cx| sensors::piglin::scan(cx, &mut m));
    assert!(!m.has(MemoryId::NearestRepellent));

    // The brute's: the nemesis and the nearby adult piglins.
    let mut b = memories(sensors::piglin::BRUTE_REQUIRES);
    b.register(MemoryId::AttackTarget);
    b.register(MemoryId::NearestLivingEntities);
    b.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(order.to_vec())),
    );
    b.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(order.to_vec()),
    );
    h.run(|cx| sensors::piglin::scan_brute(cx, &mut b));
    assert_eq!(
        b.entity(MemoryId::NearestVisibleNemesis),
        Some(EntityRef::Stored(wither))
    );
    assert_eq!(b.entities(MemoryId::NearbyAdultPiglins).len(), 2);

    // The nearest items: a gold ingot within reach is wanted, a soul torch (a repellent) is not.
    let mut items = memories(sensors::items::REQUIRES);
    items.register(MemoryId::AdmiringDisabled);
    items.register(MemoryId::AttackTarget);
    items.register(MemoryId::AteRecently);
    let torch = drop_item(
        &mut h.world,
        ItemStack::of(item("soul_torch"), 1),
        Vec3::new(1.0, 64.0, 0.5),
    );
    let ingot = drop_item(
        &mut h.world,
        ItemStack::of(item("gold_ingot"), 1),
        Vec3::new(6.0, 64.0, 6.5),
    );
    let _ = torch;
    h.run(|cx| sensors::items::scan(cx, &mut items));
    assert_eq!(
        items.entity(MemoryId::NearestVisibleWantedItem),
        Some(EntityRef::Stored(ingot))
    );
}

#[test]
fn m11c1_pg_gold_rule_angers_the_idle_piglins_that_see_the_player() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    floor(&mut world);
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 0.5)));
    let seeing = world.add_mob("minecraft:piglin", Vec3::new(4.5, 64.0, 0.5));
    let blind = world.add_mob("minecraft:piglin", Vec3::new(-4.5, 64.0, 0.5));
    let far = world.add_mob("minecraft:piglin", Vec3::new(0.5, 64.0, 20.5));
    let brute = world.add_mob("minecraft:piglin_brute", Vec3::new(2.5, 64.0, 2.5));
    for id in [seeing, far, brute] {
        brain_of(&mut world, id).memories.set(
            MemoryId::NearestVisibleLivingEntities,
            MemoryValue::Visible(NearestVisible::new(vec![EntityRef::Player(PLAYER)])),
        );
    }
    // Opening a chest: only the idle piglins within 16 that see the player.
    super::anger_nearby_piglins(&mut world, PLAYER, true);
    let angry = |world: &mut MemoryWorld, id| brain_of(world, id).memories.has(MemoryId::AngryAt);
    assert!(angry(&mut world, seeing));
    assert_eq!(
        brain_of(&mut world, seeing).memories.ttl(MemoryId::AngryAt),
        Some(600)
    );
    assert!(!angry(&mut world, blind));
    assert!(!angry(&mut world, far));
    assert!(!angry(&mut world, brute), "brutes are not piglins");
    // Breaking a guarded block: seen or not.
    super::anger_nearby_piglins(&mut world, PLAYER, false);
    assert!(angry(&mut world, blind));
    assert!(super::is_guarded(state("minecraft:chest")));
    assert!(super::is_guarded(state("minecraft:gold_block")));
    assert!(!super::is_guarded(state("minecraft:stone")));
}

// =============================================================================================
// Admiring, bartering and food
// =============================================================================================

#[test]
fn m11c1_pg_admiring_bartering_food_and_babies() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let id = world.add_mob("minecraft:piglin", Vec3::new(0.5, 64.0, 0.5));
    mob_in(&mut world, id).mob.persistence_required = true;
    // A gold ingot: held in the off hand and admired for 119 ticks; the stack shrinks by one.
    let ingot = drop_item(
        &mut world,
        ItemStack::of(item("gold_ingot"), 2),
        Vec3::new(0.5, 64.0, 0.5),
    );
    let wants = {
        let memories = brain_of(&mut world, id).memories.clone();
        with_cx(&mut world, id, |cx| {
            super::wants_to_pick_up(cx, &memories, &ItemStack::of(item("gold_ingot"), 1))
        })
    };
    assert!(wants);
    pick_up(&mut world, id, ingot);
    let off = mob_in(&mut world, id)
        .mob
        .equipment
        .get(EquipmentSlot::Offhand)
        .clone();
    assert_eq!((off.item(), off.count()), (item("gold_ingot"), 1));
    let brain = brain_of(&mut world, id);
    assert_eq!(brain.memories.ttl(MemoryId::AdmiringItem), Some(119));
    assert_eq!(items_of(&world)[0].1.count(), 1);
    // The leftover ingot leaves (it would be picked up again).
    crate::entity::remove_entity(&mut world, ingot, crate::entity::RemovalReason::Discarded);
    // A second ingot is refused while one is admired.
    let memories = brain_of(&mut world, id).memories.clone();
    assert!(!with_cx(&mut world, id, |cx| {
        super::wants_to_pick_up(cx, &memories, &ItemStack::of(item("gold_ingot"), 1))
    }));
    // The admiring ends: the barter's result is thrown, the ingot is gone.
    brain_of(&mut world, id)
        .memories
        .erase(MemoryId::AdmiringItem);
    let uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
    world.step(1);
    assert!(
        mob_in(&mut world, id)
            .mob
            .equipment
            .get(EquipmentSlot::Offhand)
            .is_empty()
    );
    let thrown: Vec<_> = items_of(&world)
        .into_iter()
        .filter(|(_, _, thrower)| *thrower == Some(uuid))
        .collect();
    assert!(!thrown.is_empty(), "the barter threw its result");
    assert!(
        thrown
            .iter()
            .all(|(_, s, _)| s.item() != item("gold_ingot"))
    );

    // Food: eaten, `ate_recently` for 200 ticks, then food is no longer wanted.
    let pork = drop_item(
        &mut world,
        ItemStack::of(item("cooked_porkchop"), 1),
        Vec3::new(0.5, 64.0, 0.5),
    );
    pick_up(&mut world, id, pork);
    assert_eq!(
        brain_of(&mut world, id).memories.ttl(MemoryId::AteRecently),
        Some(200)
    );
    let memories = brain_of(&mut world, id).memories.clone();
    assert!(!with_cx(&mut world, id, |cx| {
        super::wants_to_pick_up(cx, &memories, &ItemStack::of(item("cooked_porkchop"), 1))
    }));
    // Gold nuggets go to the inventory (the hand holds a preferred weapon), the whole stack at
    // once.
    mob_in(&mut world, id).mob.equipment.set(
        EquipmentSlot::Mainhand,
        ItemStack::of(item("golden_sword"), 1),
    );
    let nuggets = drop_item(
        &mut world,
        ItemStack::of(item("gold_nugget"), 7),
        Vec3::new(0.5, 64.0, 0.5),
    );
    pick_up(&mut world, id, nuggets);
    let Species::Piglin(data) = &mob_in(&mut world, id).species else {
        unreachable!()
    };
    assert!(
        data.inventory
            .iter()
            .any(|s| s.item() == item("gold_nugget") && s.count() == 7)
    );
    assert!(
        world
            .context_ref()
            .entities
            .get(nuggets)
            .is_none_or(|e| !e.base.is_alive())
    );

    // A baby keeps the gold it admired: in its main hand, no barter.
    let baby = world.add_mob("minecraft:piglin", Vec3::new(5.5, 64.0, 5.5));
    super::set_baby(world.context().entities.get_mut(baby).unwrap(), true);
    assert!(mob_in(&mut world, baby).is_baby());
    let gold = drop_item(
        &mut world,
        ItemStack::of(item("gold_ingot"), 1),
        Vec3::new(5.5, 64.0, 5.5),
    );
    pick_up(&mut world, baby, gold);
    brain_of(&mut world, baby)
        .memories
        .erase(MemoryId::AdmiringItem);
    world.step(1);
    let main = mob_in(&mut world, baby)
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .clone();
    assert_eq!(main.item(), item("gold_ingot"));
}

/// The bartering table rolled from `new RandomSequence(seed, gameplay/piglin_bartering)`, four
/// barters per seed, hashes to `barter.digest` (`B` lines: the count and each stack's NBT).
#[test]
fn m11c1_pg_barter_lines_match_the_oracle() {
    let expected = oracle_c1::entries(oracle_c1::BARTER);
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:piglin", Vec3::new(0.5, 64.0, 0.5));
    let this = crate::enchant::location::facts_from_world(&world, EntityRef::Stored(id)).unwrap();
    let table = crate::loot::entity::entity_table(super::BARTERING_TABLE).unwrap();
    let mut failures = Vec::new();
    let mut checked = 0;
    for seed in 0..64_i64 {
        let mut random = crate::loot::random::sequence(seed, super::BARTERING_TABLE);
        for k in 0..4 {
            let params = crate::loot::eval::EntityRoll {
                this: &this,
                attacker: None,
                direct_attacker: None,
                source: None,
                killed_by_player: false,
                attacking_player: None,
            };
            let ctx = crate::loot::eval::LootContext {
                world: &world,
                pos: BlockPos::new(0, 64, 0),
                state: 0,
                block_entity: None,
                tool: None,
                entity_present: true,
                luck: 0.0,
                maps: None,
                around: None,
            };
            let items = crate::loot::eval::generate_entity(table, &ctx, &params, &mut random);
            let parts: Vec<String> = items
                .iter()
                .map(|s| crate::entity::mob::tests::canon_compound(&s.to_nbt().unwrap()))
                .collect();
            let line = format!("B {seed} {k} n={} items={}", items.len(), parts.join(";"));
            checked += 1;
            if expected.get(&format!("B {seed} {k}")) != Some(&sha16(&line)) {
                failures.push(line);
            }
        }
    }
    assert_eq!(checked, 256);
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// =============================================================================================
// Riding, zombification, the brute
// =============================================================================================

#[test]
fn m11c1_pg_babies_ride_hoglins_three_high() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let hoglin = world.add_mob("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    let mut babies = Vec::new();
    for i in 0..4 {
        let id = world.add_mob("minecraft:piglin", Vec3::new(0.5 + f64::from(i), 64.0, 0.5));
        if let Species::Piglin(data) = &mut mob_in(&mut world, id).species {
            data.baby = true;
        }
        babies.push(id);
    }
    let rode: Vec<bool> = babies
        .iter()
        .map(|&b| with_cx(&mut world, b, |cx| super::start_riding(cx, hoglin)))
        .collect();
    assert_eq!(rode, [true, true, true, false]);
    let vehicle =
        |world: &MemoryWorld, id: i32| world.context_ref().entities.get(id).unwrap().base.vehicle;
    assert_eq!(vehicle(&world, babies[0]), Some(hoglin));
    assert_eq!(vehicle(&world, babies[1]), Some(babies[0]));
    assert_eq!(vehicle(&world, babies[2]), Some(babies[1]));
    assert_eq!(vehicle(&world, babies[3]), None);
    // The hoglin is controlled by the baby riding it.
    assert_eq!(
        crate::entity::mount::controlling_passenger(&world, hoglin),
        Some(babies[0])
    );
}

#[test]
fn m11c1_pg_piglin_zombifies_outside_the_nether() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let id = world.add_mob("minecraft:piglin", Vec3::new(0.5, 64.0, 0.5));
    let mob = mob_in(&mut world, id);
    mob.mob.persistence_required = true;
    mob.mob.equipment.set(
        EquipmentSlot::Mainhand,
        ItemStack::of(item("golden_sword"), 1),
    );
    if let Species::Piglin(data) = &mut mob.species {
        data.time_in_overworld = super::CONVERSION_TIME;
        data.inventory = vec![ItemStack::of(item("gold_nugget"), 3)];
    }
    world.step(1);
    assert!(
        world.context_ref().entities.get(id).is_none(),
        "the piglin left"
    );
    let zombified = world
        .context_ref()
        .entities
        .iter()
        .find(|e| e.base.type_id == type_of("zombified_piglin"))
        .map(|e| e.base.id)
        .expect("a zombified piglin");
    let mob = mob_in(&mut world, zombified);
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Mainhand).item(),
        item("golden_sword")
    );
    assert!(mob.mob.can_pick_up_loot);
    assert!(
        items_of(&world)
            .iter()
            .any(|(_, s, _)| s.item() == item("gold_nugget"))
    );
}

/// The oracle's `piglin_zombified` conversions (Paper, shared entity random): a piglin created
/// at the cell centre and added, then `finishConversion`.
#[test]
fn m11c1_pg_piglin_conversion_matches_the_convert_oracle() {
    let digest = oracle_c1::entries(oracle_c1::CONVERT);
    let f = fixture::parse(oracle_c1::SCRIPT)
        .into_iter()
        .find(|f| f.name == "c1c_flat")
        .unwrap();
    let mut failures = Vec::new();
    for seed in 0..6_i64 {
        let mut world = f.world();
        world.context().environment.difficulty = 2;
        world.seed_randoms(seed + 1000, seed, 0);
        let mut piglin = crate::entity::mob::spawn::create(
            &mut world,
            type_of("piglin"),
            Vec3::new(72.5, 64.0, 72.5),
        );
        piglin.base.yaw = 0.0;
        piglin.base.old_yaw = 0.0;
        if let EntityKind::Mob(record) = &mut piglin.kind {
            record.mob.body.head_yaw = 0.0;
            record.mob.body.body_yaw = 0.0;
        }
        let id = crate::entity::add_fresh_entity(&mut world, piglin);
        with_cx(&mut world, id, |cx| {
            super::finish_conversion(cx, &Memories::default());
        });
        let new = world
            .context_ref()
            .entities
            .iter()
            .find(|e| e.base.type_id == type_of("zombified_piglin"))
            .map(|e| e.base.id)
            .expect("converted");
        let lr = crate::loot::random::RandomSource::next_long(&mut world.context().random);
        let er = world.context().entity_random.next_long();
        let entity = world.context_ref().entities.get(new).unwrap();
        let nbt = crate::entity::mob::tests::canon_compound(
            &crate::entity::mob::tests::vanilla_save(entity),
        );
        let line = format!(
            "V c1c_flat 3 piglin_zombified {seed} result=zombified_piglin lr={lr:x} er={er:x} nbt={nbt}"
        );
        let key = format!("V c1c_flat 3 piglin_zombified {seed}");
        if digest.get(&key) != Some(&sha16(&line)) {
            failures.push(line);
        }
    }
    assert!(failures.is_empty(), "differ:\n{}", failures.join("\n"));
}

#[test]
fn m11c1_pg_brute_home_axe_anger_and_codec() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    floor(&mut world);
    let mut brute = crate::entity::mob::spawn::create(
        &mut world,
        type_of("piglin_brute"),
        Vec3::new(3.5, 64.0, 4.5),
    );
    let local = crate::world::difficulty::DifficultyInstance::at(&world, BlockPos::new(3, 64, 4));
    crate::entity::mob::spawn::finalize_with(
        &mut world,
        &mut brute,
        SpawnReason::Natural,
        &mut crate::entity::mob::spawn::SpawnGroupData::default(),
        local,
    );
    let id = crate::entity::add_fresh_entity(&mut world, brute);
    let mob = mob_in(&mut world, id);
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Mainhand).item(),
        item("golden_axe")
    );
    assert!(mob.mob.can_pick_up_loot);
    assert_eq!(super::super::piglin_brute::xp_reward(mob), Some(20));
    let home = brain_of(&mut world, id)
        .memories
        .get(MemoryId::Home)
        .cloned();
    assert_eq!(
        home,
        Some(MemoryValue::GlobalPos {
            dimension: "minecraft:overworld".to_owned(),
            pos: BlockPos::new(3, 64, 4),
        })
    );
    // A player's hit makes it angry at the player; no gold rule.
    let mut player = PlayerFacts::standing(PLAYER, Vec3::new(5.5, 64.0, 4.5));
    player.armor[3] = item("golden_helmet");
    world.add_player(player);
    let mut source = crate::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(PLAYER));
    source.direct = Some(EntityRef::Player(PLAYER));
    crate::entity::mob::living::hurt_stored(&mut world, id, &source, 1.0);
    assert!(brain_of(&mut world, id).memories.has(MemoryId::AngryAt));

    // The piglin's codec round-trips its keys, the inventory too.
    let mut data = super::PiglinData {
        immune_to_zombification: true,
        time_in_overworld: 12,
        baby: true,
        cannot_hunt: true,
        inventory: vec![ItemStack::of(item("gold_nugget"), 5)],
        ..super::PiglinData::default()
    };
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    let mut back = super::PiglinData::default();
    back.load(&out);
    data.inventory
        .resize(super::INVENTORY_SIZE, ItemStack::EMPTY);
    assert_eq!(back, data);
    assert!(Species::for_type(type_of("piglin")).has_runtime_codec());
    assert!(Species::for_type(type_of("piglin_brute")).has_runtime_codec());
}

#[test]
fn m11c1_pg_piglin_brain_activities_and_targets() {
    let mut h = Harness::new("minecraft:piglin", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 2;
    let player = PlayerFacts::standing(PLAYER, Vec3::new(3.5, 64.0, 0.5));
    h.world.add_player(player);
    let brain = brain_of(&mut h.world, h.id);
    assert_eq!(brain.sensors().len(), 5);
    assert!(brain.is_active(Activity::Idle));
    for memory in [
        MemoryId::AdmiringItem,
        MemoryId::CelebrateLocation,
        MemoryId::RideTarget,
        MemoryId::AngryAt,
        MemoryId::UniversalAnger,
        MemoryId::AteRecently,
        MemoryId::SpearStatus,
        MemoryId::ItemPickupCooldownTicks,
        MemoryId::HuntedRecently,
    ] {
        assert!(brain.memories.is_registered(memory), "{memory:?}");
    }
    // The nearest valid target: the player not wearing gold, then nothing near a zombified.
    let mut m = brain.memories.clone();
    m.set(
        MemoryId::NearestTargetablePlayerNotWearingGold,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    let found = h.run(|cx| super::find_nearest_valid_attack_target(cx, &mut m));
    assert_eq!(found, Some(EntityRef::Player(PLAYER)));
    let zombified = h
        .world
        .add_mob("minecraft:zombified_piglin", Vec3::new(2.5, 64.0, 2.5));
    m.set(
        MemoryId::NearestVisibleZombified,
        MemoryValue::Entity(EntityRef::Stored(zombified)),
    );
    assert_eq!(
        h.run(|cx| super::find_nearest_valid_attack_target(cx, &mut m)),
        None
    );
    // The activity order: admiring wins over fighting.
    let brain = brain_of(&mut h.world, h.id);
    brain.memories.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    brain
        .memories
        .set(MemoryId::AdmiringItem, MemoryValue::Bool(true));
    h.mob(|cx| {
        let mut ai = cx.mob_mut().ai.take().unwrap();
        let brain = ai.brain.as_deref_mut().unwrap();
        super::update_activity(cx, brain);
        assert!(brain.is_active(Activity::AdmireItem));
        brain.memories.erase(MemoryId::AdmiringItem);
        super::update_activity(cx, brain);
        assert!(brain.is_active(Activity::Fight));
        cx.mob_mut().ai = Some(ai);
    });
    assert!(mob_in(&mut h.world, h.id).mob.aggressive);
}

// =============================================================================================
// The oracle
// =============================================================================================

/// Known difference (M11a, shared): an equipment enchantment roll that hits enchants nothing in
/// Plank, and vanilla's enchanting draws more from the level random.
const KNOWN: [&str; 1] = ["S piglin hard 2"];

/// The piglin's and the brute's `A`, `S` and `P` lines hash to `mobdata_c1.digest` (the `P`
/// lines are the structure-reason spawns: Plank's chunk-generation reason).
#[test]
fn m11c1_pg_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    let expected = oracle_c1::entries(oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1), Some(&("piglin" | "piglin_brute"))) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                let reason = if *tag == "P" {
                    SpawnReason::ChunkGen
                } else {
                    SpawnReason::Natural
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    reason,
                )
            }
            _ => continue,
        };
        checked += 1;
        if &digest(&line) != hash && !KNOWN.contains(&key.as_str()) {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 74, "A, S and P lines of both kinds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The ticks of the piglin's idle trace (`c1t_flat` case 4, `sseed=105`) that match: the
/// sensors, the idle activity and its first look and do-nothing choices. At tick 53 the idle
/// movement `RunOne` shuffles again: the oracle reseeds each shuffling list's own random, Plank
/// shares `G` between the piglin's two idle lists (compared statistically, design risk 1).
const TRACE_MATCHED: usize = 52;

/// The piglin's idle trace against `trace_c1.digest`: its sensor delays come from `sseed`
/// (2, 14, 0, 5 and 3 in sensor order) and the idle `RunOne`s shuffle from `G` seeded with it.
#[test]
fn m11c1_pg_piglin_idle_trace_matches_the_oracle() {
    let script = oracle_c1::script_of("c1t_");
    let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], "c1t_flat", 4);
    assert_eq!(lines.len(), 121);
    let expected = oracle_c1::entries(oracle_c1::TRACE);
    let first = lines
        .iter()
        .enumerate()
        .find(|(tick, line)| sha16(line) != expected[&format!("c1t_flat:4:{tick}")]);
    if let Some((tick, line)) = first {
        assert!(
            tick > TRACE_MATCHED,
            "first divergence at tick {tick}:\n{line}"
        );
    }
    let mut brain = Brain::new(
        &super::brain_spec(),
        &mut crate::util::java_random::JavaRandom::new(105),
    );
    brain.delay_sensors(&mut crate::util::java_random::JavaRandom::new(105));
    let delays: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
    assert_eq!(delays, [2, 14, 0, 5, 3]);
}
