//! The fishing hook (package FI): the cast's start and draws, the open-water check, the fishing
//! timers, the tick's states, the reel-in's durability and catch, and the Lure and Luck of the
//! Sea values of the rod.

use std::collections::BTreeMap;
use std::sync::Arc;

use plank_data::blocks::default_state;
use plank_items::components::ComponentValue;
use plank_items::components::records::Enchantments;
use plank_items::registry::{Enchantments as EnchantmentRegistry, Ref};
use plank_items::{ComponentType, ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const PLAYER: i32 = 5;

fn rod() -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(ROD).unwrap(), 1)
}

fn enchanted_rod(enchantment: &str, level: i32) -> ItemStack {
    let mut stack = rod();
    let mut levels = BTreeMap::new();
    levels.insert(
        Ref::<EnchantmentRegistry>::from_name(enchantment).unwrap(),
        level,
    );
    stack.set(
        ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(Arc::new(Enchantments { levels })),
    );
    stack
}

/// A world with a water pool of `radius` around (0, 63..=64, 0) over a stone floor.
fn pool(radius: i32) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    let water = default_state("minecraft:water").unwrap();
    let stone = default_state("minecraft:stone").unwrap();
    for x in -radius..=radius {
        for z in -radius..=radius {
            world.put(BlockPos::new(x, 62, z), stone);
            world.put(BlockPos::new(x, 63, z), water);
            world.put(BlockPos::new(x, 64, z), water);
        }
    }
    world
}

/// A player at (0, 66, 4) holding a rod.
fn add_player(world: &mut MemoryWorld) -> PlayerFacts {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(0.0, 66.0, 4.0));
    facts.hands[0] = ItemId::from_name(ROD).unwrap();
    world.add_player(facts);
    facts
}

fn caster(facts: &PlayerFacts, yaw: f32, pitch: f32) -> Caster {
    Caster {
        entity_id: facts.entity_id,
        uuid: facts.uuid,
        feet: facts.feet,
        eyes: facts.eyes,
        yaw,
        pitch,
    }
}

fn fisher(facts: &PlayerFacts) -> Fisher {
    Fisher {
        entity_id: facts.entity_id,
        feet: facts.feet,
        luck: 0.0,
    }
}

fn hook(world: &MemoryWorld, id: i32) -> FishingHookState {
    *state(world, id).unwrap()
}

fn hook_mut(world: &mut MemoryWorld, id: i32) -> &mut FishingHookState {
    state_mut(world, id).unwrap()
}

/// A hook in the water at (0.5, 64.3, 0.5), bobbing, owned by the player.
fn bobbing(world: &mut MemoryWorld, facts: &PlayerFacts) -> i32 {
    let id = cast(world, &caster(facts, 180.0, 0.0), &rod()).unwrap();
    let entity = world.context().entities.get_mut(id).unwrap();
    entity.base.pos = Vec3::new(0.5, 64.3, 0.5);
    entity.base.old_pos = entity.base.pos;
    entity.base.motion = Vec3::ZERO;
    hook_mut(world, id).state = HookState::Bobbing;
    id
}

fn count(world: &MemoryWorld, pick: impl Fn(&EntityKind) -> bool) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| pick(&entity.kind))
        .count()
}

#[test]
fn cast_starts_behind_the_eyes_and_draws_after_the_uuid() {
    let mut world = pool(3);
    world.context().entity_random = JavaRandom::new(42);
    let facts = add_player(&mut world);
    let id = cast(&mut world, &caster(&facts, 0.0, 0.0), &rod()).unwrap();
    // The same draws by hand: the UUID, then one triangle per axis.
    let mut random = JavaRandom::new(42);
    let uuid = insecure_uuid(&mut random);
    let drawn: Vec<f64> = (0..3).map(|_| random.triangle(0.5, 0.010_336_5)).collect();
    let entity = world.context_ref().entities.get(id).unwrap();
    assert_eq!(entity.base.uuid, uuid);
    // Yaw 0 looks south (+z): the hook starts 0.3 in front of the player at eye height.
    assert!((entity.base.pos.x - 0.0).abs() < 1e-3);
    assert!((entity.base.pos.y - facts.eyes.y).abs() < 1e-12);
    assert!((entity.base.pos.z - (4.0 + 0.3)).abs() < 1e-3);
    // The direction (0, 0, 1) has length 1: the factors are 0.6 plus the draws.
    assert!((entity.base.motion.z - (0.6 + drawn[2])).abs() < 1e-3);
    assert!(entity.base.motion.z > 1.0 && entity.base.motion.z < 1.2);
    // Three draws per axis and no more: the next draw is the fourth after the uuid's two longs.
    assert_eq!(
        world.context().entity_random.next_int(1000),
        random.next_int(1000)
    );
    let EntityKind::Projectile(projectile) = &world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!("not a projectile");
    };
    assert_eq!(projectile.common.owner, Some(facts.uuid));
    assert_eq!(hook_of(&world, facts.uuid), Some(id));
}

#[test]
fn cast_pitch_lifts_the_motion_and_clamps_it() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    // Looking 45 degrees up: the vertical part equals the horizontal one before the scale.
    let id = cast(&mut world, &caster(&facts, 0.0, -45.0), &rod()).unwrap();
    let motion = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!(motion.y > 0.0);
    assert!((motion.y / motion.z - 1.0).abs() < 0.05, "{motion:?}");
    // Straight up: the slope is clamped to 5.
    let up = cast(&mut world, &caster(&facts, 0.0, -90.0), &rod()).unwrap();
    let motion = world.context_ref().entities.get(up).unwrap().base.motion;
    assert!(motion.y / motion.z.abs().max(1e-9) > 4.0);
}

#[test]
fn open_water_needs_water_below_and_air_above() {
    let mut world = pool(3);
    let at = BlockPos::new(0, 64, 0);
    assert!(calculate_open_water(&world, at));
    // A block in the 5 by 5 area breaks it: a stone in the water layer ...
    world.put(
        BlockPos::new(2, 64, 2),
        default_state("minecraft:stone").unwrap(),
    );
    assert!(!calculate_open_water(&world, at));
    world.put(
        BlockPos::new(2, 64, 2),
        default_state("minecraft:water").unwrap(),
    );
    assert!(calculate_open_water(&world, at));
    // ... or one in the air two blocks above.
    world.put(
        BlockPos::new(-2, 66, 1),
        default_state("minecraft:stone").unwrap(),
    );
    assert!(!calculate_open_water(&world, at));
}

#[test]
fn open_water_refuses_a_layer_of_air_first_and_water_above_air() {
    let mut world = pool(3);
    // A hook one block higher: the layer below it is the water's top, the first layer is
    // water again, but then water after air (a cell at the top layer) is refused.
    assert!(calculate_open_water(&world, BlockPos::new(0, 65, 0)));
    assert!(!calculate_open_water(&world, BlockPos::new(0, 66, 0)));
    world.put(
        BlockPos::new(1, 66, 1),
        default_state("minecraft:water").unwrap(),
    );
    assert!(!calculate_open_water(&world, BlockPos::new(0, 65, 0)));
}

#[test]
fn lily_pad_counts_as_air_above_water() {
    let mut world = pool(3);
    let pad = default_state("minecraft:lily_pad").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 65, z), pad);
        }
    }
    assert!(calculate_open_water(&world, BlockPos::new(0, 64, 0)));
}

#[test]
fn rod_enchantments_give_lure_speed_and_luck() {
    assert_eq!(lure_speed(&rod()), 0);
    assert_eq!(luck_bonus(&rod()), 0);
    // Lure: 5 seconds per level, in ticks.
    assert_eq!(lure_speed(&enchanted_rod("minecraft:lure", 3)), 300);
    assert_eq!(
        luck_bonus(&enchanted_rod("minecraft:luck_of_the_sea", 3)),
        3
    );
    assert_eq!(luck_bonus(&enchanted_rod("minecraft:lure", 3)), 0);
}

#[test]
fn a_fish_comes_after_the_three_waits() {
    let mut world = pool(3);
    world.context().entity_random = JavaRandom::new(1234);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    let block = BlockPos::new(0, 64, 0);
    let mut sync = JavaRandom::new(99);
    // The first call starts the wait: Paper's 100 to 600 ticks.
    catching_fish(&mut world, id, block, &mut sync);
    let lured = hook(&world, id).time_until_lured;
    assert!((100..=600).contains(&lured), "{lured}");
    // The waits run down to a bite.
    let mut ticks = 0;
    while !hook(&world, id).biting {
        catching_fish(&mut world, id, block, &mut sync);
        ticks += 1;
        assert!(ticks < 5000, "no bite");
    }
    let bite = hook(&world, id);
    assert!((20..=40).contains(&bite.nibble), "{}", bite.nibble);
    assert_eq!(bite.time_until_hooked, bite.time_until_hooked.min(0));
    // The hook dips when the fish bites: `-0.4 * nextFloat(0.6, 1)`.
    let motion = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!((-0.4..=-0.24).contains(&motion.y), "{motion:?}");
    // The nibble runs out and the fish lets go.
    for _ in 0..bite.nibble {
        catching_fish(&mut world, id, block, &mut sync);
    }
    let after = hook(&world, id);
    assert!(!after.biting);
    assert_eq!((after.nibble, after.time_until_lured), (0, 0));
}

#[test]
fn lure_shortens_the_first_wait() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    hook_mut(&mut world, id).lure_speed = 500;
    let mut sync = JavaRandom::new(1);
    catching_fish(&mut world, id, BlockPos::new(0, 64, 0), &mut sync);
    // Lure V: 100 to 600 minus 500.
    assert!(hook(&world, id).time_until_lured <= 100);
    // A speed past the longest wait leaves one tick (Paper's guard).
    hook_mut(&mut world, id).time_until_lured = 0;
    hook_mut(&mut world, id).lure_speed = 10_000;
    catching_fish(&mut world, id, BlockPos::new(0, 64, 0), &mut sync);
    assert_eq!(hook(&world, id).time_until_lured, 1);
}

#[test]
fn a_hook_in_water_bobs_and_the_owner_leaving_discards_it() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    hook_mut(&mut world, id).state = HookState::Flying;
    world.step(3);
    let hook = hook(&world, id);
    assert_eq!(hook.state, HookState::Bobbing);
    // The owner puts the rod away: the next tick discards the hook.
    let mut away = facts;
    away.hands[0] = ItemId::AIR;
    world.set_players(vec![away]);
    world.step(1);
    assert!(
        world
            .context_ref()
            .entities
            .get(id)
            .is_none_or(|e| !e.base.is_alive())
    );
    assert_eq!(hook_of(&world, facts.uuid), None);
}

#[test]
fn a_hook_too_far_from_its_owner_is_discarded() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    let mut far = facts;
    far.feet = Vec3::new(40.0, 66.0, 0.0);
    world.set_players(vec![far]);
    world.step(1);
    assert_eq!(hook_of(&world, facts.uuid), None);
    let _ = id;
}

#[test]
fn a_flying_hook_lands_in_the_water_with_the_motion_scaled() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    let id = cast(&mut world, &caster(&facts, 0.0, 0.0), &rod()).unwrap();
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.pos = Vec3::new(0.5, 64.5, 0.5);
        entity.base.old_pos = entity.base.pos;
        entity.base.motion = Vec3::new(1.0, 0.0, 1.0);
    }
    world.step(1);
    let entity = world.context_ref().entities.get(id).unwrap();
    assert_eq!(hook(&world, id).state, HookState::Bobbing);
    // The motion was scaled by (0.3, 0.2, 0.3) and the tick ended there (no drag, no move).
    assert!(
        (entity.base.motion.x - 0.3).abs() < 1e-9,
        "{:?}",
        entity.base.motion
    );
    assert!((entity.base.motion.z - 0.3).abs() < 1e-9);
}

#[test]
fn retrieving_a_bite_costs_one_and_brings_the_loot() {
    let mut world = pool(3);
    world.context().entity_random = JavaRandom::new(77);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    hook_mut(&mut world, id).nibble = 12;
    let damage = retrieve(&mut world, id, &fisher(&facts), &rod());
    assert_eq!(damage, 1);
    assert_eq!(hook_of(&world, facts.uuid), None);
    assert_eq!(count(&world, |kind| matches!(kind, EntityKind::Item(_))), 1);
    assert_eq!(
        count(&world, |kind| matches!(kind, EntityKind::ExperienceOrb(_))),
        1
    );
}

#[test]
fn retrieving_without_a_bite_costs_nothing_and_without_a_rod_nothing_happens() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    assert_eq!(retrieve(&mut world, id, &fisher(&facts), &rod()), 0);
    assert_eq!(count(&world, |kind| matches!(kind, EntityKind::Item(_))), 0);
    assert_eq!(hook_of(&world, facts.uuid), None);
}

#[test]
fn retrieving_a_hook_on_the_ground_costs_two() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    world.context().entities.get_mut(id).unwrap().base.on_ground = true;
    assert_eq!(retrieve(&mut world, id, &fisher(&facts), &rod()), 2);
}

#[test]
fn retrieving_a_hooked_item_costs_three_and_pulls_it() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    let spawn = crate::entity::item::SpawnSpec {
        pos: [0.5, 64.3, 0.5],
        motion: [0.0; 3],
        pickup_delay: 10,
        thrower: None,
    };
    let item = crate::entity::item::spawn(
        &mut world,
        ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1),
        &spawn,
    )
    .unwrap();
    hook_mut(&mut world, id).hooked_in = Some(EntityRef::Stored(item));
    hook_mut(&mut world, id).state = HookState::HookedInEntity;
    assert_eq!(retrieve(&mut world, id, &fisher(&facts), &rod()), 3);
    let pull = world.context_ref().entities.get(item).unwrap().base.motion;
    // A tenth of the way to the player at (0, 66, 4) from (0.5, 64.3, 0.5).
    assert!((pull.z - 0.35).abs() < 1e-9, "{pull:?}");
    assert!((pull.y - 0.17).abs() < 1e-9, "{pull:?}");
}

#[test]
fn a_hooked_entity_is_followed_and_let_go_when_gone() {
    let mut world = pool(3);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    let spawn = crate::entity::item::SpawnSpec {
        pos: [1.5, 64.0, 1.5],
        motion: [0.0; 3],
        pickup_delay: 10,
        thrower: None,
    };
    let item = crate::entity::item::spawn(
        &mut world,
        ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1),
        &spawn,
    )
    .unwrap();
    hook_mut(&mut world, id).hooked_in = Some(EntityRef::Stored(item));
    hook_mut(&mut world, id).state = HookState::HookedInEntity;
    follow_hooked(&mut world, id, Some(EntityRef::Stored(item)));
    let pos = world.context_ref().entities.get(id).unwrap().base.pos;
    assert!((pos.x - 1.5).abs() < 1e-9 && (pos.z - 1.5).abs() < 1e-9);
    assert!((pos.y - (64.0 + 0.25 * 0.8)).abs() < 1e-6, "{pos:?}");
    remove_entity(&mut world, item, RemovalReason::Discarded);
    follow_hooked(&mut world, id, Some(EntityRef::Stored(item)));
    let after = hook(&world, id);
    assert_eq!((after.state, after.hooked_in), (HookState::Flying, None));
}

/// The splash check under the approaching fish: 26.3 asks for a water block at the fish
/// position; 26.4 asks for water fluid there, so a waterlogged block counts.
#[test]
fn splash_check_reads_the_fluid_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let mut world = pool(2);
    let wet_slab = plank_data::blocks::block("minecraft:oak_slab")
        .unwrap()
        .state_with(&[("waterlogged", "true")])
        .unwrap();
    world.put(BlockPos::new(4, 63, 0), wet_slab);
    let check = |world: &MemoryWorld| {
        (
            is_water_block(world, 0.5, 63.5, 0.5),
            is_water_block(world, 4.5, 63.5, 0.5),
            is_water_block(world, 4.5, 62.5, 0.5),
        )
    };
    assert_eq!(check(&world), (true, false, false), "26.3: blocks only");
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(check(&world), (true, true, false), "26.4: the fluid counts");
    });
}

/// The bite's dip draws from the synchronised random: seeded with the UUID xor the game
/// time every tick in 26.3; in 26.4 one stream seeded 0 at the cast, reseeded only before
/// the bite drift, so the dip that starts a bite is its first float.
#[test]
fn bite_dip_draws_from_the_synchronised_stream() {
    use plank_data::{GameVersion, game_data};

    let run = |version: GameVersion| {
        game_data::with_version(version, || {
            let mut world = pool(3);
            world.context().entity_random = JavaRandom::new(42);
            let facts = add_player(&mut world);
            let id = bobbing(&mut world, &facts);
            let hook = hook_mut(&mut world, id);
            hook.time_until_hooked = 1;
            hook.nibble = 0;
            let uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
            // `step` advances the game time before the entity tick runs.
            let time = world.game_time() + 1;
            world.step(1);
            let motion = world.context_ref().entities.get(id).unwrap().base.motion;
            let seed = match version {
                GameVersion::V26_3 => {
                    #[allow(clippy::cast_possible_truncation, reason = "UUID low bits")]
                    let least = (uuid as u64).cast_signed();
                    least ^ time
                }
                GameVersion::V26_4 => 0,
            };
            let dip = -0.4_f32 * next_float_between(&mut JavaRandom::new(seed), 0.6, 1.0);
            // The tick's last act on the motion is the 0.92 drag.
            let expected = f64::from(dip) * 0.92;
            assert!(
                (motion.y - expected).abs() < 1e-9,
                "{version:?}: motion.y {} != dip {expected}",
                motion.y
            );
        });
    };
    run(GameVersion::V26_3);
    run(GameVersion::V26_4);
}

/// The caught item entity keeps the pickup delay a new item entity has: none.
#[test]
fn a_caught_item_can_be_picked_up_at_once() {
    let mut world = pool(3);
    world.context().entity_random = JavaRandom::new(77);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    hook_mut(&mut world, id).nibble = 12;
    assert_eq!(retrieve(&mut world, id, &fisher(&facts), &rod()), 1);
    let delays: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some(item.pickup_delay),
            _ => None,
        })
        .collect();
    assert!(!delays.is_empty());
    assert!(delays.iter().all(|&delay| delay == 0), "{delays:?}");
}

/// The whole life of the timers over many bites, pinned as one fingerprint: the order of the
/// draws, the hook's counters and motion, and every particle and sound with its numbers.
#[test]
fn the_timer_stream_is_pinned_draw_for_draw() {
    use std::fmt::Write as _;

    let mut world = pool(8);
    world.context().entity_random = JavaRandom::new(77);
    let facts = add_player(&mut world);
    let id = bobbing(&mut world, &facts);
    world.context().events.drain().for_each(drop);
    world.context().events.entities.take();
    let mut sync = JavaRandom::new(5);
    let mut trace = String::new();
    for tick in 0..6000 {
        catching_fish(&mut world, id, BlockPos::new(0, 64, 0), &mut sync);
        let now = hook(&world, id);
        let motion = world.context_ref().entities.get(id).unwrap().base.motion;
        let random = world.context_ref().entity_random.state();
        let side: Vec<_> = world.context().events.drain().collect();
        let entity = world.context().events.entities.take();
        writeln!(
            trace,
            "{tick} {now:?} {motion:?} {random} {side:?} {entity:?}"
        )
        .unwrap();
    }
    // Every branch ran.
    for seen in [
        "Sound",
        "biting: true",
        "count: 0 }",
        "count: 1 }",
        "count: 2 }",
        "count: 3 }",
    ] {
        assert!(trace.contains(seen), "no {seen}");
    }
    let fingerprint = trace.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    assert_eq!(fingerprint, 0xf6c0_538c_e407_0390, "{fingerprint:#x}");
}

/// The rain roll comes first and the roof roll second: under a roof and without rain only the
/// second one slows the waits.
#[test]
fn the_roof_roll_is_the_second_one() {
    let hook_at = BlockPos::new(0, 64, 0);
    let mut world = pool(8);
    for (level, slowed) in [(15, false), (0, true)] {
        world.set_sky_light(BlockPos::new(0, 65, 0), level);
        for first_is_low in [true, false] {
            // Spread out, since neighbouring seeds have nearly the same first roll.
            let seed = (0..1_000)
                .map(|n| n * 0x9E37_79B9_7F4A_i64)
                .find(|&seed| {
                    let mut rolls = JavaRandom::new(seed);
                    let (first, second) = (rolls.next_float(), rolls.next_float());
                    (first < 0.25) == first_is_low && (second < 0.5) != first_is_low
                })
                .unwrap();
            world.context().entity_random = JavaRandom::new(seed);
            let stands_still = fishing_speed(&mut world, hook_at) == 0;
            assert_eq!(stands_still, slowed && !first_is_low);
        }
    }
}
