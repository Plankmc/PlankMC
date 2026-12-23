//! Paper's activation range (M10 design D7, spike S4).

use plank_data::entities::{ActivationType, entity_type_id};
use plank_data::shapes::Aabb;
use plank_types::Vec3;

use super::*;

fn type_of(name: &str) -> i32 {
    i32::from(entity_type_id(name).unwrap())
}

/// A box `width` wide and `height` high standing at `(x, y, z)`.
fn box_at(x: f64, y: f64, z: f64, width: f64, height: f64) -> Aabb {
    let half = width / 2.0;
    [x - half, y, z - half, x + half, y + height, z + half]
}

fn player_at(x: f64, z: f64) -> Aabb {
    box_at(x, -60.0, z, 0.6, 1.8)
}

/// An old entity resting on the ground with no motion.
fn resting(id: i32, type_id: i32, tick_count: i32) -> ActivationFacts {
    ActivationFacts {
        id,
        type_id,
        tick_count,
        alive: true,
        portal_cooldown: 0,
        in_portal: false,
        remaining_fire_ticks: -1,
        on_ground: true,
        in_water: false,
        motion: Vec3::default(),
        arrow_in_ground: None,
    }
}

#[test]
fn activation_ranges_and_immunities() {
    // Paper's default ranges (D2) and the types M10 simulates.
    assert_eq!(range(ActivationType::Misc), 16);
    assert_eq!(range(ActivationType::Animal), 32);
    assert_eq!(range(ActivationType::Monster), 32);
    assert_eq!(range(ActivationType::Raider), 64);
    assert_eq!(range(ActivationType::Water), 16);
    assert_eq!(range(ActivationType::Villager), 32);
    assert_eq!(range(ActivationType::FlyingMonster), 32);
    let (item, orb) = (
        type_of("minecraft:item"),
        type_of("minecraft:experience_orb"),
    );
    assert_eq!(activation_type(item), ActivationType::Misc);
    assert_eq!(activation_type(orb), ActivationType::Misc);
    assert_eq!(
        activation_type(type_of("minecraft:zombie")),
        ActivationType::Monster
    );

    // S4: the area is the player's box inflated per axis, not a sphere. An orb at |dx| 10,
    // |dz| 14 (17.2 blocks away) is activated; an item at |dz| 18 is not.
    let mut state = ActivationState::new();
    state.set_server_tick(500);
    let players = [player_at(0.5, 0.5)];
    let candidates = [
        (1, orb, box_at(10.5, -60.0, 14.5, 0.5, 0.5)),
        (2, item, box_at(10.5, -60.0, 18.5, 0.25, 0.25)),
        (3, item, box_at(16.5, -60.0, 0.5, 0.25, 0.25)),
    ];
    state.activate(&players, &candidates, DEFAULT_SIMULATION_DISTANCE, 384);
    assert_eq!(state.entity(1).activated_tick, 500);
    assert_ne!(state.entity(2).activated_tick, 500);
    // 16.5 − 0.125 − 0.8 = 15.575 < 16: inside the lateral reach of the box.
    assert_eq!(state.entity(3).activated_tick, 500);
    // The vertical reach is the level height: far below or above still counts.
    state.set_server_tick(501);
    state.activate(
        &players,
        &[(4, item, box_at(0.5, 250.0, 0.5, 0.25, 0.25))],
        DEFAULT_SIMULATION_DISTANCE,
        384,
    );
    assert_eq!(state.entity(4).activated_tick, 501);
    // A simulation distance of 1 caps every range at 8 blocks.
    state.set_server_tick(502);
    state.activate(&players, &candidates, 1, 384);
    assert_eq!(state.entity(1).activated_tick, 500);
    // An activated entity is active through its tick, old or not.
    state.set_server_tick(500);
    assert_eq!(state.check(&resting(1, orb, 400)), Activity::Active);

    // `checkEntityImmunities`, in Paper's order.
    let fresh = EntityActivation::default();
    let base = resting(9, item, 400);
    let burning = ActivationFacts {
        remaining_fire_ticks: 5,
        ..base
    };
    assert_eq!(immunity(&burning, &fresh, 500), 2);
    let kept = EntityActivation {
        immunity_tick: 510,
        ..fresh
    };
    assert_eq!(immunity(&base, &kept, 500), 1);
    let swimming = ActivationFacts {
        in_water: true,
        ..base
    };
    assert_eq!(immunity(&swimming, &fresh, 500), 100);
    let falling = ActivationFacts {
        on_ground: false,
        ..base
    };
    assert_eq!(immunity(&falling, &fresh, 500), 100);
    let gliding = ActivationFacts {
        motion: Vec3::new(0.01, 0.0, 0.0),
        ..base
    };
    assert_eq!(immunity(&gliding, &fresh, 500), 100);
    let creeping = ActivationFacts {
        motion: Vec3::new(0.003, 0.0, 0.0),
        ..base
    };
    assert_eq!(immunity(&creeping, &fresh, 500), -1);
    assert_eq!(immunity(&resting(9, orb, 400), &fresh, 500), 20);
    assert_eq!(immunity(&base, &fresh, 500), -1);

    // The piston keep-alive: active and immune for 20 server ticks.
    let mut state = ActivationState::new();
    state.set_server_tick(1000);
    state.keep_alive(5);
    assert_eq!(state.entity(5).activated_tick, 1020);
    assert_eq!(state.entity(5).immunity_tick, 1020);
    state.set_server_tick(1020);
    assert_eq!(state.check(&resting(5, orb, 400)), Activity::Active);
    state.forget(5);
    assert_eq!(state.entity(5), EntityActivation::default());
}

#[test]
fn item_full_tick_every_4_when_inactive() {
    // S4: an old item far from every player runs one full tick on its
    // `(tick_count + id) % 4 == 0` tick and its inactive tick otherwise; no catch-up. The
    // server ticks three times per step (frozen ticks between the steps), so the 20-tick
    // immunity check only fires when a step falls on it.
    let item = type_of("minecraft:item");
    let id = 13;
    let mut state = ActivationState::new();
    let mut tick_count = 400;
    let mut server_tick = 2000;
    let mut full = Vec::new();
    for _ in 0..40 {
        server_tick += 3;
        state.set_server_tick(server_tick);
        state.activate(
            &[player_at(0.5, 0.5)],
            &[],
            DEFAULT_SIMULATION_DISTANCE,
            384,
        );
        tick_count += 1;
        let activity = state.check(&resting(id, item, tick_count));
        if (tick_count + id) % 4 == 0 {
            assert_eq!(activity, Activity::Active, "tick {tick_count}");
        }
        if activity.runs_full_tick() {
            full.push(tick_count);
        }
    }
    // Every 4th tick, plus the steps that fell on an immunity check (an item resting with no
    // motion has no immunity: it is temporarily active for that tick).
    let every_fourth: Vec<i32> = (401..=440).filter(|t| (t + id) % 4 == 0).collect();
    let extra: Vec<i32> = full
        .iter()
        .copied()
        .filter(|t| !every_fourth.contains(t))
        .collect();
    assert_eq!(full.len(), every_fourth.len() + extra.len());
    assert!(extra.len() <= 2, "{extra:?}");

    // A young item (under 200 ticks) is never throttled (S4: bit-identical trajectories at 10
    // and 20 blocks).
    for tick in 1..FIRST_TICK_IMMUNITY {
        assert_eq!(state.check(&resting(id, item, tick)), Activity::Active);
    }
    // Dead entities and entities with a portal cooldown are not throttled either.
    let dead = ActivationFacts {
        alive: false,
        ..resting(id, item, 402)
    };
    assert_eq!(state.check(&dead), Activity::Active);
    let portal = ActivationFacts {
        portal_cooldown: 3,
        ..resting(id, item, 402)
    };
    assert_eq!(state.check(&portal), Activity::Active);
}

#[test]
fn tnt_and_falling_never_throttled() {
    // S4: a TNT at 40 blocks and falling sand at 44 blocks ticked every step.
    let mut state = ActivationState::new();
    for name in ["minecraft:tnt", "minecraft:falling_block"] {
        let type_id = type_of(name);
        assert!(always_active(type_id), "{name}");
        for step in 0..40 {
            state.set_server_tick(5000 + 3 * step);
            let facts = ActivationFacts {
                on_ground: false,
                ..resting(77, type_id, 300 + i32::try_from(step).unwrap())
            };
            assert_eq!(state.check(&facts), Activity::Active, "{name} step {step}");
        }
    }
    // Paper's other never-throttled types; items, orbs and armor stands are throttled.
    for name in [
        "minecraft:minecart",
        "minecraft:tnt_minecart",
        "minecraft:oak_boat",
        "minecraft:bamboo_chest_raft",
        "minecraft:end_crystal",
        "minecraft:firework_rocket",
        "minecraft:trident",
        "minecraft:snowball",
        "minecraft:fireball",
        "minecraft:wind_charge",
        "minecraft:lightning_bolt",
        "minecraft:eye_of_ender",
        "minecraft:player",
    ] {
        assert!(always_active(type_of(name)), "{name}");
    }
    for name in [
        "minecraft:item",
        "minecraft:experience_orb",
        "minecraft:armor_stand",
        "minecraft:arrow",
        "minecraft:item_frame",
    ] {
        assert!(!always_active(type_of(name)), "{name}");
    }
    // A never-throttled entity in the activation pass is activated without a box test.
    state.set_server_tick(6000);
    state.activate(
        &[player_at(0.5, 0.5)],
        &[(
            78,
            type_of("minecraft:tnt"),
            box_at(40.5, -60.0, 0.5, 0.98, 0.98),
        )],
        DEFAULT_SIMULATION_DISTANCE,
        384,
    );
    assert_eq!(state.entity(78).activated_tick, 6000);
}

#[test]
fn orb_temporary_move_cancelled() {
    let orb = type_of("minecraft:experience_orb");
    // S4: an old orb far from every player kept its position and motion for 40 frozen steps.
    // Its 20-tick immunity check counts server ticks, frozen ones included; with three server
    // ticks per step starting on a phase that never meets the check, it never runs.
    let mut state = ActivationState::new();
    let mut server_tick = 3000;
    for step in 0..40 {
        server_tick += 20;
        state.set_server_tick(server_tick);
        let facts = resting(21, orb, 400 + step);
        // `server_tick − Integer.MIN_VALUE − 1` is 7 (mod 20) away from the check here.
        assert_ne!((server_tick - i64::from(i32::MIN) - 1) % 20, 0);
        assert_eq!(state.check(&facts), Activity::Inactive, "step {step}");
    }
    // When a stepped tick falls on the check, the orb gets its 20 ticks of immunity
    // (SPIGOT-6644) and runs fully through them; it is not "temporarily active".
    let mut state = ActivationState::new();
    let check_tick = 3013; // 3013 − MIN − 1 ≡ 0 (mod 20)
    assert_eq!((check_tick - i64::from(i32::MIN) - 1) % 20, 0);
    state.set_server_tick(check_tick);
    assert_eq!(state.check(&resting(22, orb, 400)), Activity::Active);
    assert_eq!(state.entity(22).activated_tick, check_tick + 20);
    assert!(!state.cancels_self_move(22, orb, true));
    state.set_server_tick(check_tick + 20);
    assert_eq!(state.check(&resting(22, orb, 401)), Activity::Active);
    // The next check is due 20 ticks after the last activated tick: at once.
    state.set_server_tick(check_tick + 21);
    assert_eq!(state.check(&resting(22, orb, 402)), Activity::Active);
    assert_eq!(state.entity(22).activated_tick, check_tick + 41);
    state.set_server_tick(check_tick + 43);
    assert_eq!(state.check(&resting(22, orb, 403)), Activity::Inactive);

    // A non-item with no immunity (an armor stand at rest) is temporarily active on the
    // check: its own move of exactly its motion is cancelled; an item's never is.
    let stand = type_of("minecraft:armor_stand");
    state.set_server_tick(check_tick);
    assert_eq!(
        state.check(&resting(23, stand, 400)),
        Activity::TemporarilyActive
    );
    assert!(state.is_temporarily_active(23));
    assert!(state.cancels_self_move(23, stand, true));
    assert!(!state.cancels_self_move(23, stand, false));
    assert!(!state.cancels_self_move(23, type_of("minecraft:item"), true));
    // The flag only lasts for that tick.
    state.set_server_tick(check_tick + 1);
    assert_eq!(state.check(&resting(23, stand, 401)), Activity::Inactive);
    assert!(!state.is_temporarily_active(23));
}

/// An old item (past the first-tick immunity) at `pos` in the air, as the store keeps it.
fn old_item(id: i32, pos: Vec3) -> crate::entity::Entity {
    let stack = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:stone").unwrap(),
        1,
    );
    let uuid = 0x3000 + u128::from(id.unsigned_abs());
    let spawn = crate::entity::item::SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion: [0.0; 3],
        pickup_delay: 10,
        thrower: None,
    };
    let mut entity = crate::entity::item::new_entity(id, uuid, stack, &spawn, 0.0);
    entity.base.tick_count = 400;
    entity
}

#[test]
fn store_activation_drives_the_entity_phase() {
    use crate::entity::{RemovalReason, add_fresh_entity};
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, PlayerFacts};

    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    // The chunks of both items exist (loaded and entity ticking).
    world.put(plank_types::BlockPos::new(0, 0, 0), stone);
    world.put(plank_types::BlockPos::new(48, 0, 0), stone);
    world.add_player(PlayerFacts::standing(1, Vec3::new(0.5, 64.0, 0.5)));
    // Old items falling in the air: one 8 blocks from the player (inside the misc range of
    // 16), one 48 blocks away.
    let (near, far) = (100, 101);
    add_fresh_entity(&mut world, old_item(near, Vec3::new(8.5, 100.0, 0.5)));
    add_fresh_entity(&mut world, old_item(far, Vec3::new(48.5, 100.0, 0.5)));

    // Server ticks 1..=12 are clear of the far item's first immunity check (on the server
    // ticks ≡ 13 mod 20 counted from `Integer.MIN_VALUE`), so it runs its full tick only when
    // `(tick_count + id) % 4 == 0` and stays still otherwise.
    for step in 1..=12 {
        let y =
            |world: &MemoryWorld, id: i32| world.context_ref().entities.get(id).unwrap().base.pos.y;
        let (near_y, far_y) = (y(&world, near), y(&world, far));
        world.step(1);
        let activation = &world.context_ref().entities.activation;
        assert_eq!(activation.server_tick(), i64::from(step));
        assert_eq!(activation.entity(near).activated_tick, i64::from(step));
        assert_ne!(activation.entity(far).activated_tick, i64::from(step));
        assert!(y(&world, near) < near_y, "step {step}: the near item falls");
        let tick_count = world
            .context_ref()
            .entities
            .get(far)
            .unwrap()
            .base
            .tick_count;
        let full = (tick_count + far) % 4 == 0;
        assert_eq!(
            y(&world, far) < far_y,
            full,
            "step {step}: tick {tick_count}"
        );
    }

    // A removed entity's activation state is forgotten.
    let store = &mut world.context().entities;
    assert!(store.remove(near, RemovalReason::Discarded).is_some());
    assert_eq!(store.activation.entity(near), EntityActivation::default());
    // An unknown id is active.
    assert_eq!(store.check_activation(near), Activity::Active);
}

// =============================================================================================
// Mobs (M11a design D12)
// =============================================================================================

/// An old mob resting on the ground with nothing going on.
fn resting_mob(id: i32, name: &str) -> MobActivationFacts {
    MobActivationFacts {
        base: resting(id, type_of(name), 1_000),
        leashed_to_player: false,
        at_last_climbable: false,
        jumping: false,
        hurt: false,
        has_effects: false,
        freezing: false,
        has_target: false,
        animal_baby_or_in_love: false,
        target_goal_running: false,
        ignited_creeper: false,
        angry_bee: false,
        panicking_villager: false,
        working_villager: false,
        llama_in_caravan: false,
        sheared_sheep: false,
    }
}

/// M11b CS: an ignited creeper is immune for 20 ticks, after a baby or loving animal and
/// before a running target goal.
#[test]
fn ignited_creeper_immunity() {
    let never = EntityActivation::default();
    let mut creeper = resting_mob(1, "minecraft:creeper");
    assert_eq!(mob_immunity(&creeper, &never, 5_000, &mut [0; 4]), -1);
    creeper.ignited_creeper = true;
    assert_eq!(mob_immunity(&creeper, &never, 5_000, &mut [0; 4]), 20);
    creeper.target_goal_running = true;
    assert_eq!(mob_immunity(&creeper, &never, 5_000, &mut [0; 4]), 20);
    creeper.animal_baby_or_in_love = true;
    assert_eq!(mob_immunity(&creeper, &never, 5_000, &mut [0; 4]), 5);
}

/// Every immunity of Paper's mob chain, each shadowing the ones after it.
#[test]
fn mob_immunities_in_paper_order() {
    let never = EntityActivation::default();
    let none = &mut [0; 4];
    let zombie = resting_mob(1, "minecraft:zombie");
    assert_eq!(mob_immunity(&zombie, &never, 5_000, none), -1);
    let check = |edit: &dyn Fn(&mut MobActivationFacts)| {
        let mut facts = zombie;
        edit(&mut facts);
        mob_immunity(&facts, &never, 5_000, &mut [0; 4])
    };
    assert_eq!(check(&|f| f.target_goal_running = true), 0);
    assert_eq!(
        check(&|f| {
            f.target_goal_running = true;
            f.has_target = true;
        }),
        20
    );
    assert_eq!(
        check(&|f| {
            f.has_target = true;
            f.hurt = true;
        }),
        1
    );
    for edit in [
        (|f: &mut MobActivationFacts| f.jumping = true) as fn(&mut MobActivationFacts),
        |f| f.has_effects = true,
        |f| f.freezing = true,
        |f| f.at_last_climbable = true,
    ] {
        assert_eq!(check(&|f| edit(f)), 1);
    }
    assert_eq!(
        check(&|f| {
            f.hurt = true;
            f.base.on_ground = false;
        }),
        100
    );
    assert_eq!(check(&|f| f.base.motion = Vec3::new(0.01, 0.0, 0.0)), 100);
    assert_eq!(check(&|f| f.base.in_water = true), 100);
    assert_eq!(
        check(&|f| {
            f.base.in_water = true;
            f.base.remaining_fire_ticks = 5;
        }),
        2
    );
    // The piston keep-alive comes after fire.
    let pushed = EntityActivation {
        immunity_tick: 5_000,
        ..EntityActivation::default()
    };
    assert_eq!(mob_immunity(&zombie, &pushed, 5_000, &mut [0; 4]), 1);
    // A baby or loving animal: 5, before a running target goal.
    let mut cow = resting_mob(2, "minecraft:cow");
    cow.animal_baby_or_in_love = true;
    cow.target_goal_running = true;
    assert_eq!(mob_immunity(&cow, &never, 5_000, &mut [0; 4]), 5);
}

/// The wake-up budget comes first: an animal inactive for more than 1200 ticks wakes for 100
/// while a budget unit is left; monsters after 400.
#[test]
fn mob_wake_ups_spend_the_budget() {
    let cow = resting_mob(2, "minecraft:cow");
    let zombie = resting_mob(1, "minecraft:zombie");
    let at = |tick: i64| EntityActivation {
        activated_tick: tick,
        ..EntityActivation::default()
    };
    let mut budgets = [1, 0, 1, 0];
    assert_eq!(mob_immunity(&cow, &at(0), 1_200, &mut budgets), -1);
    assert_eq!(mob_immunity(&cow, &at(0), 1_201, &mut budgets), 100);
    assert_eq!(budgets, [0, 0, 1, 0]);
    assert_eq!(mob_immunity(&cow, &at(0), 1_201, &mut budgets), -1);
    assert_eq!(mob_immunity(&zombie, &at(0), 401, &mut budgets), 100);
    assert_eq!(budgets, [0, 0, 0, 0]);
}

/// The budgets refill by one per stepped tick up to 4 (animals, villagers) and 8 (monsters,
/// flying monsters).
#[test]
fn wake_up_budgets_refill_per_tick() {
    let mut state = ActivationState::new();
    for _ in 0..3 {
        state.activate(&[], &[], 10, 384);
    }
    assert_eq!(state.wakeups(), [3, 3, 3, 3]);
    for _ in 0..10 {
        state.activate(&[], &[], 10, 384);
    }
    assert_eq!(state.wakeups(), [4, 4, 8, 8]);
}

/// `check_mob`: young, dead and leashed mobs are active; an old idle mob far from players is
/// inactive between its immunity checks and temporarily active on them.
#[test]
fn check_mob_follows_check_if_active() {
    let mut state = ActivationState::new();
    state.set_server_tick(100);
    let mut young = resting_mob(1, "minecraft:zombie");
    young.base.tick_count = 10;
    assert_eq!(state.check_mob(&young), Activity::Active);
    let mut leashed = resting_mob(2, "minecraft:zombie");
    leashed.leashed_to_player = true;
    assert_eq!(state.check_mob(&leashed), Activity::Active);
    let idle = resting_mob(3, "minecraft:zombie");
    // `Integer.MIN_VALUE` start: (100 − MIN − 1) % 20 decides the first check.
    let mut answers = Vec::new();
    for tick in 100..140 {
        state.set_server_tick(tick);
        answers.push(state.check_mob(&idle));
    }
    let temporarily = answers
        .iter()
        .filter(|a| **a == Activity::TemporarilyActive)
        .count();
    assert_eq!(temporarily, 2);
    assert_eq!(
        answers.iter().filter(|a| **a == Activity::Active).count(),
        0
    );
}
