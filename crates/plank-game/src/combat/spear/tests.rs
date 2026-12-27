//! Spears (M10b design B45–B47; X2 S12, S13): S12's arena with the Attacker (1) at
//! (0.5, y, 0.5) facing +x (eyes 1.62 up) and victims on the same line.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use super::*;
use crate::interaction::clip::view_vector;
use crate::loot::tests::tool;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const Y: f64 = 64.0;

fn iron_spear() -> ItemStack {
    tool("minecraft:iron_spear", &[])
}

/// S12's Attacker with `weapon` (attack damage 3: an iron spear) at full strength, standing.
fn jabber(weapon: ItemStack) -> StabAttacker {
    StabAttacker {
        stack: weapon.clone(),
        attacker: AttackerSnapshot {
            id: 1,
            pos: Vec3::new(0.5, Y, 0.5),
            yaw: -90.0,
            weapon,
            attack_damage: 3.0,
            attack_knockback: 0.0,
            strength: 1.0,
            fall_distance: 0.0,
            on_ground: true,
            on_climbable: false,
            in_water: false,
            blind: false,
            passenger: false,
            sprinting: false,
            known_lateral_speed_sqr: 0.0,
            movement_speed: 0.1,
            fall_flying: false,
            main_hand: None,
        },
        eyes: Vec3::new(0.5, Y + 1.62, 0.5),
        look: view_vector(0.0, -90.0),
        known_movement: Vec3::ZERO,
        known_speed: Vec3::ZERO,
        creative: false,
        pitch: 0.0,
        interaction_range: 3.0,
        using_main_hand: false,
        food_level: 20,
        wielder: Wielder::Player,
    }
}

/// A standing player at `feet` with the float box of the game (0.6f by 1.8f: the half width
/// widened is a hair above 0.3, which decides X2 S12's 2.0 hit).
fn standing(id: i32, feet: Vec3) -> PlayerFacts {
    let mut facts = PlayerFacts::standing(id, feet);
    let half = f64::from(0.6_f32) / 2.0;
    facts.bounding_box = [
        feet.x - half,
        feet.y,
        feet.z - half,
        feet.x + half,
        feet.y + f64::from(1.8_f32),
        feet.z + half,
    ];
    facts
}

/// A world with the Attacker and players at feet `xs` (ids 2, 3, ...) on its line.
fn arena(xs: &[f64]) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world.add_player(standing(1, Vec3::new(0.5, Y, 0.5)));
    for (i, x) in xs.iter().enumerate() {
        let id = i32::try_from(i).unwrap() + 2;
        world.add_player(standing(id, Vec3::new(*x, Y, 0.5)));
    }
    world
}

fn hits(effects: &[AttackEffect]) -> Vec<&StabHit> {
    effects
        .iter()
        .filter_map(|e| match e {
            AttackEffect::StabHit(hit) => Some(&**hit),
            _ => None,
        })
        .collect()
}

fn hit_targets(world: &MemoryWorld, attacker: &StabAttacker) -> Vec<EntityRef> {
    hits(&stab(world, attacker))
        .iter()
        .map(|hit| hit.target)
        .collect()
}

fn sound(name: &str) -> u32 {
    sound_id(name).unwrap()
}

#[test]
fn stab_needs_full_charge() {
    // `minimum_attack_charge` 1.0: refused five ticks ahead of a full charge.
    use crate::combat::strength::{AttackStrength, minimum_attack_charge};
    let spear = iron_spear();
    assert_eq!(minimum_attack_charge(&spear), 1.0);
    // attack_speed 4 − 2.947… ≈ 1.0526: a delay of 19 ticks.
    let speed = 4.0 + f64::from(-2.947_368_4_f32);
    let charged = |ticker: i32| {
        !AttackStrength {
            ticker,
            swap_ticker: ticker,
        }
        .cannot_attack_with(speed, 1.0, 5)
    };
    assert!(!charged(0), "right after a punch or a jab");
    assert!(!charged(13));
    assert!(charged(14));
}

#[test]
fn stab_ray_2_to_45_margin_0125() {
    // X2 S12: far face 1.8 misses, 2.0 hits; near face 4.6 hits, 4.7 misses.
    for (x, hit) in [
        (2.0, false),
        (2.2, true),
        (3.5, true),
        (5.4, true),
        (5.5, false),
    ] {
        let world = arena(&[x]);
        let found = hit_targets(&world, &jabber(iron_spear()));
        assert_eq!(!found.is_empty(), hit, "victim at {x}");
    }
    // The known movement along the look stretches the ray.
    let world = arena(&[5.5]);
    let mut moving = jabber(iron_spear());
    moving.known_movement = Vec3::new(0.2, 0.0, 0.0);
    assert_eq!(hit_targets(&world, &moving), [EntityRef::Player(2)]);
    // A solid block in front ends the ray.
    let mut walled = arena(&[3.5]);
    walled.put(
        plank_types::BlockPos::new(1, 65, 0),
        plank_data::blocks::default_state("minecraft:stone").unwrap(),
    );
    assert!(hit_targets(&walled, &jabber(iron_spear())).is_empty());
}

#[test]
fn stab_creative_range_65() {
    // X2 S12: a creative jab reaches a victim at 6.9 (near face 6.1).
    let world = arena(&[6.9]);
    let mut creative = jabber(iron_spear());
    assert!(hit_targets(&world, &creative).is_empty());
    creative.creative = true;
    assert_eq!(hit_targets(&world, &creative), [EntityRef::Player(2)]);
    assert_eq!(
        reach(&iron_spear(), Wielder::Player, true, 5.0),
        (2.0, 6.5, 0.125)
    );
    assert_eq!(
        reach(&ItemStack::EMPTY, Wielder::Player, false, 3.0),
        (0.0, 3.0, 0.0)
    );
}

#[test]
fn stab_hits_every_entity_on_ray() {
    // X2 S12: two players in line (3.5 and 4.6) are both hit, 3 each.
    let world = arena(&[3.5, 4.6]);
    let effects = stab(&world, &jabber(iron_spear()));
    let found = hits(&effects);
    assert_eq!(found.len(), 2);
    for hit in &found {
        assert_eq!(hit.damage, Some(3.0));
        assert_eq!(hit.weapon_damage, Some(1));
        assert_eq!(hit.knockback, Some(0.0));
    }
    // Spectators and dead players are not on the ray.
    let mut world = arena(&[3.5]);
    let mut spectator = PlayerFacts::standing(3, Vec3::new(4.0, Y, 0.5));
    spectator.spectator = true;
    world.add_player(spectator);
    assert_eq!(
        hit_targets(&world, &jabber(iron_spear())),
        [EntityRef::Player(2)]
    );
}

/// `PiercingWeapon.canHitEntity`'s last test: the jab skips everything sharing the
/// attacker's root vehicle in 26.3 (`isPassengerOfSameVehicle`) and, in 26.4, its entity
/// graph (`isPartOfSameEntityGraph`). The Attacker rides player 2, player 3 rides it too and
/// player 4 rides nothing.
#[test]
fn stab_skips_the_attacker_stack() {
    use plank_data::{GameVersion, game_data};

    let run = || {
        let mut world = arena(&[2.2, 3.3, 4.4]);
        let mut rider = standing(1, Vec3::new(0.5, Y, 0.5));
        rider.vehicle = Some(2);
        world.add_player(rider);
        let mut passenger = standing(3, Vec3::new(3.3, Y, 0.5));
        passenger.vehicle = Some(2);
        world.add_player(passenger);
        hit_targets(&world, &jabber(iron_spear()))
    };
    // 26.3: the vehicle and the other passenger of its stack are skipped.
    assert_eq!(run(), [EntityRef::Player(4)]);
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(run(), [EntityRef::Player(4)], "26.4: the same entity graph");
    });
}

/// The one difference between the two rules: 26.3 asks the root vehicle, so a dragon part is
/// its own root, while 26.4's graph root of a part is its parent dragon's. A player riding
/// the dragon jabs the part in 26.3 only; the dragon itself is skipped in both.
#[test]
fn stab_skips_dragon_parts_of_the_ridden_dragon_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = || {
        let mut world = arena(&[]);
        let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(10.5, Y, 0.5));
        assert!(crate::entity::mob::kinds::ender_dragon::parts::ensure(
            &mut world, dragon
        ));
        let list = match &world.context_ref().entities.get(dragon).unwrap().kind {
            EntityKind::Mob(mob) => mob.mob.parts.clone().unwrap(),
            _ => panic!("not a mob"),
        };
        let part = list.ids().next().unwrap();
        world.context().entities.sync_parts(dragon, &list);
        // A rider id of its own: entity ids start at 1 and the dragon takes the first one,
        // so reusing the arena's player 1 would make the rider ride itself in the lookup
        // (real levels hand players and entities ids from one counter).
        let mut rider = standing(1000, Vec3::new(0.5, Y, 0.5));
        rider.vehicle = Some(dragon);
        world.add_player(rider);
        (
            can_hit(&world, 1000, EntityRef::Stored(part)),
            can_hit(&world, 1000, EntityRef::Stored(dragon)),
        )
    };
    assert_eq!(run(), (true, false), "26.3: a part is its own root vehicle");
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(run(), (false, false), "26.4: the part shares the graph");
    });
}

fn base_mut(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::EntityBase {
    &mut world.context().entities.get_mut(id).unwrap().base
}

fn sulfur_mut(
    world: &mut MemoryWorld,
    id: i32,
) -> &mut crate::entity::mob::kinds::sulfur_cube::SulfurCubeData {
    let crate::entity::EntityKind::Mob(mob) =
        &mut world.context().entities.get_mut(id).unwrap().kind
    else {
        panic!("not a mob");
    };
    let crate::entity::mob::species::Species::SulfurCube(data) = &mut mob.species else {
        panic!("not a sulfur cube");
    };
    data
}

/// S12's arena with the Attacker under `id`: stored targets take their ids from the same
/// counter, starting at 1, so a test with one needs an attacker id of its own.
fn arena_with_attacker(id: i32) -> (MemoryWorld, StabAttacker) {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world.add_player(standing(id, Vec3::new(0.5, Y, 0.5)));
    let mut attacker = jabber(iron_spear());
    attacker.attacker.id = id;
    (world, attacker)
}

/// `PiercingWeapon.canHitEntity` first rejects a target invulnerable to the piercing weapon
/// (`Entity.isInvulnerableToPiercingWeapon`: `isInvulnerable`, the `Invulnerable` flag or the
/// temporary window), with the sulfur cube's override for a primed cube.
#[test]
fn stab_skips_invulnerable_targets() {
    let (mut world, jab) = arena_with_attacker(1000);
    let villager = world.add_mob("minecraft:villager", Vec3::new(2.2, Y, 0.5));
    assert_eq!(hit_targets(&world, &jab), [EntityRef::Stored(villager)]);
    base_mut(&mut world, villager).invulnerable = true;
    assert!(hit_targets(&world, &jab).is_empty(), "Invulnerable:1b");
    // The temporary window is `isInvulnerable` too.
    base_mut(&mut world, villager).invulnerable = false;
    base_mut(&mut world, villager).invulnerable_time = 5;
    assert!(hit_targets(&world, &jab).is_empty());
    base_mut(&mut world, villager).invulnerable_time = 0;
    assert_eq!(hit_targets(&world, &jab), [EntityRef::Stored(villager)]);
}

/// A player's temporary invulnerability window is part of its facts, so the jab skips it like
/// any other target's.
#[test]
fn stab_skips_a_player_in_its_invulnerable_window() {
    let (mut world, jab) = arena_with_attacker(1000);
    let mut hurt = standing(3, Vec3::new(2.2, Y, 0.5));
    hurt.invulnerable_time = 5;
    world.add_player(hurt);
    assert!(hit_targets(&world, &jab).is_empty());
    world.add_player(standing(3, Vec3::new(2.2, Y, 0.5)));
    assert_eq!(hit_targets(&world, &jab), [EntityRef::Player(3)]);
    // The permanent flag is `isInvulnerable` for a player too.
    let mut flagged = standing(3, Vec3::new(2.2, Y, 0.5));
    flagged.invulnerable = true;
    world.add_player(flagged);
    assert!(hit_targets(&world, &jab).is_empty(), "Invulnerable:1b");
}

/// The sulfur cube's `isInvulnerableToPiercingWeapon` override: a primed cube is hit even when
/// the `Invulnerable` flag is set (priming makes it permanently invulnerable in the game).
#[test]
fn stab_hits_a_primed_sulfur_cube() {
    let (mut world, jab) = arena_with_attacker(1000);
    let cube = world.add_mob("minecraft:sulfur_cube", Vec3::new(3.5, Y + 1.5, 0.5));
    base_mut(&mut world, cube).invulnerable = true;
    assert!(hit_targets(&world, &jab).is_empty());
    sulfur_mut(&mut world, cube).fuse = 20;
    assert_eq!(hit_targets(&world, &jab), [EntityRef::Stored(cube)]);
}

/// `getRootVehicle` and `getGraphRoot` have no step bound: a stack 65 vehicles deep still
/// walks to the top, and the loop that would end the walk cannot be mounted (the mount
/// refuses a passenger already in the vehicle's chain).
#[test]
fn stab_root_vehicle_and_graph_root_walk_a_long_chain_to_the_top() {
    let mut world = MemoryWorld::new();
    let chain: Vec<i32> = (0..66)
        .map(|_| world.add_mob("minecraft:pig", Vec3::new(0.5, Y, 0.5)))
        .collect();
    for pair in chain.windows(2) {
        assert!(
            crate::entity::mount::mount(&mut world, pair[0], pair[1]),
            "mount {} on {}",
            pair[0],
            pair[1]
        );
    }
    assert_eq!(
        root_vehicle(&world, chain[0]),
        chain[65],
        "the top of 65 vehicles"
    );
    assert!(
        !crate::entity::mount::mount(&mut world, chain[65], chain[0]),
        "a vehicle loop is refused"
    );
    // A dragon part's graph root is its parent's root vehicle.
    let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(10.5, Y, 0.5));
    assert!(crate::entity::mob::kinds::ender_dragon::parts::ensure(
        &mut world, dragon
    ));
    let list = match &world.context_ref().entities.get(dragon).unwrap().kind {
        EntityKind::Mob(mob) => mob.mob.parts.clone().unwrap(),
        _ => panic!("not a mob"),
    };
    let part = list.ids().next().unwrap();
    world.context().entities.sync_parts(dragon, &list);
    assert!(crate::entity::mount::mount(&mut world, dragon, chain[0]));
    assert_eq!(graph_root(&world, part), chain[65]);
}

#[test]
fn stab_damage_type_spear_and_sounds() {
    let world = arena(&[3.5]);
    let effects = stab(&world, &jabber(iron_spear()));
    let hit = hits(&effects)[0];
    assert_eq!(hit.source.kind, "minecraft:spear");
    assert_eq!(hit.source.causing, Some(EntityRef::Player(1)));
    assert_eq!(hit.direction, crate::combat::attack::yaw_direction(-90.0));
    assert!(!hit.magic);
    let tail = &effects[1..];
    assert_eq!(
        tail,
        [
            AttackEffect::StabHitSound {
                sound: sound("minecraft:item.spear.hit"),
            },
            AttackEffect::LevelSound {
                sound: sound("minecraft:item.spear.attack"),
                except_attacker: true,
                volume: 1.0,
                pitch: 1.0,
            },
            AttackEffect::StabSwing,
        ]
    );
    // Sharpness V: 1 + 0.5 × 4 = 3 more (X2 S12: 6) and `animate 2`.
    let sharp = tool("minecraft:iron_spear", &[("minecraft:sharpness", 5)]);
    let effects = stab(&world, &jabber(sharp));
    let hit = hits(&effects)[0];
    assert_eq!(hit.damage, Some(6.0));
    assert!(hit.magic);
    // Half charged (a spear in use skips the scale): (0.2 + 0.8 × 0.25) × 3.
    let mut weak = jabber(iron_spear());
    weak.attacker.strength = 0.5;
    let effects = stab(&world, &weak);
    assert!((hits(&effects)[0].damage.unwrap() - 1.2).abs() < 1e-6);
    weak.using_main_hand = true;
    let effects = stab(&world, &weak);
    assert_eq!(hits(&effects)[0].damage, Some(3.0));
}

#[test]
fn stab_miss_still_sounds_and_swings() {
    // A miss: no stab, the hit sound is skipped by the application (nothing was affected),
    // the attack sound to the others and the swing still go.
    let world = arena(&[]);
    let effects = stab(&world, &jabber(iron_spear()));
    assert!(hits(&effects).is_empty());
    assert!(effects.contains(&AttackEffect::StabSwing));
    assert!(effects.contains(&AttackEffect::LevelSound {
        sound: sound("minecraft:item.spear.attack"),
        except_attacker: true,
        volume: 1.0,
        pitch: 1.0,
    }));
    // No piercing weapon: nothing.
    assert!(stab(&world, &jabber(tool("minecraft:iron_sword", &[]))).is_empty());
}

#[test]
fn stab_always_carries_knockback() {
    // The stab always carries its knockback (the 0.4 then the extra), so a blocked hurt still
    // knocks back (the application applies it whatever the hurt did, X2 S12).
    let world = arena(&[3.5]);
    let effects = stab(
        &world,
        &jabber(tool("minecraft:iron_spear", &[("minecraft:knockback", 2)])),
    );
    let hit = hits(&effects)[0];
    assert_eq!(hit.knockback, Some(1.0), "Knockback II: 2 / 2");
    assert_eq!(f64::from(STAB_KNOCKBACK), f64::from(0.4_f32));
}

/// The kinetic attacker after 20 ticks of use, moving `per_tick` blocks east each tick.
fn charger(per_tick: f64) -> KineticAttacker {
    let mut stab = jabber(iron_spear());
    stab.known_speed = Vec3::new(per_tick, 0.0, 0.0);
    stab.using_main_hand = true;
    KineticAttacker {
        stab,
        slot: EquipmentSlot::Mainhand,
        base_attack_damage: 1.0,
        heading: view_vector(0.0, -90.0),
        use_key: 0,
    }
}

fn charge(
    world: &MemoryWorld,
    attacker: &KineticAttacker,
    memory: &mut KineticMemory,
    ticks_used: i32,
    now: i64,
) -> Vec<AttackEffect> {
    let mut attacker = attacker.clone();
    attacker.use_key = now - i64::from(ticks_used);
    kinetic_hits(world, &attacker, memory, ticks_used, now, &|_| Vec3::ZERO)
}

#[test]
fn kinetic_delay_speed_damage_s13() {
    // X2 S13 (iron spear: delay 12, multiplier 0.95, damage at 4.6 relative, knockback at
    // 5.1): 4 b/s nothing; 6 b/s 6 damage; 10 b/s 10 damage.
    assert_eq!(kinetic_damage(1.0, 6.000_000_000_000_001, 0.95), 6.0);
    assert_eq!(kinetic_damage(1.0, 10.0, 0.95), 10.0);
    let world = arena(&[3.5]);
    for (per_tick, damage) in [(0.2, None), (0.3, Some(6.0)), (0.5, Some(10.0))] {
        let mut memory = KineticMemory::default();
        let effects = charge(&world, &charger(per_tick), &mut memory, 20, 100);
        let found = hits(&effects);
        assert_eq!(
            found.first().and_then(|hit| hit.damage),
            damage,
            "{per_tick}"
        );
        if damage.is_some() {
            assert_eq!(found[0].knockback, Some(0.0), "above 5.1 b/s: knockback");
            assert_eq!(found[0].weapon_damage, Some(1));
        }
    }
    // Before the delay: nothing, however fast.
    let mut memory = KineticMemory::default();
    assert!(charge(&world, &charger(0.5), &mut memory, 11, 100).is_empty());
    // Standing still: nothing.
    assert!(charge(&world, &charger(0.0), &mut memory, 20, 100).is_empty());
    // A target moving away as fast: no relative speed, so no damage, yet the attacker's own
    // speed (above 5.1) still knocks it back (vanilla's knockback condition).
    let mut memory = KineticMemory::default();
    let away = kinetic_hits(&world, &charger(0.5), &mut memory, 20, 100, &|target| {
        if target == EntityRef::Player(2) {
            Vec3::new(0.5, 0.0, 0.0)
        } else {
            Vec3::ZERO
        }
    });
    let away = hits(&away);
    assert_eq!(away.len(), 1);
    assert_eq!(away[0].damage, None);
    assert_eq!(away[0].knockback, Some(0.0));
    // The marking tick: the charge is due once `delay_ticks` have passed.
    let mut state = LivingState::new_player();
    let mut world = arena(&[]);
    let mut ctx = NoCtx {
        world: &mut world,
        events: crate::living::LivingEvents::new(),
    };
    kinetic_tick(&mut state, &mut ctx, &iron_spear(), 72_000 - 11);
    assert_eq!(state.weapons.kinetic_due, None);
    kinetic_tick(&mut state, &mut ctx, &iron_spear(), 72_000 - 12);
    assert_eq!(state.weapons.kinetic_due, Some(12));
}

#[test]
fn kinetic_contact_cooldown_10() {
    let world = arena(&[3.5]);
    let attacker = charger(0.3);
    let mut memory = KineticMemory::default();
    // The use started at 80: ticks used 20 at 100.
    assert_eq!(
        hits(&charge(&world, &attacker, &mut memory, 20, 100)).len(),
        1
    );
    assert!(charge(&world, &attacker, &mut memory, 21, 101).is_empty());
    assert!(charge(&world, &attacker, &mut memory, 29, 109).is_empty());
    assert_eq!(
        hits(&charge(&world, &attacker, &mut memory, 30, 110)).len(),
        1
    );
    // A new use forgets the contacts.
    assert_eq!(
        hits(&charge(&world, &attacker, &mut memory, 20, 111)).len(),
        1
    );
}

#[test]
fn kinetic_event_2_no_hit_sound() {
    let world = arena(&[3.5]);
    let mut memory = KineticMemory::default();
    let effects = charge(&world, &charger(0.5), &mut memory, 20, 100);
    assert!(matches!(effects[0], AttackEffect::StabHit(_)));
    assert_eq!(effects[1..], [AttackEffect::KineticHitEvent]);
    // The use start plays `item.spear.use` to the others.
    let mut world = arena(&[]);
    let mut ctx = NoCtx {
        world: &mut world,
        events: crate::living::LivingEvents::new(),
    };
    use_start(&mut ctx, &iron_spear());
    let events = ctx.events.take();
    assert!(matches!(
        events.as_slice(),
        [LivingEvent::OthersSound { sound: s, except_self: true, .. }]
            if *s == sound("minecraft:item.spear.use")
    ));
}

#[test]
fn lunge_impulse_durability_exhaustion() {
    let world = arena(&[]);
    let lunge = tool("minecraft:iron_spear", &[("minecraft:lunge", 2)]);
    let effects = stab(&world, &jabber(lunge.clone()));
    let impulse = effects
        .iter()
        .find_map(|e| match e {
            AttackEffect::Impulse(v) => Some(*v),
            _ => None,
        })
        .unwrap();
    // X2 S12: 0.458 × 2 along the look (+x), nothing vertical.
    assert!((impulse.x - 0.916).abs() < 1e-6, "{impulse:?}");
    assert_eq!(impulse.y, 0.0);
    assert!(impulse.z.abs() < 1e-6);
    assert!(effects.contains(&AttackEffect::WeaponDamage { amount: 1 }));
    assert!(effects.contains(&AttackEffect::Exhaustion(8.0)));
    assert!(effects.contains(&AttackEffect::LevelSound {
        sound: sound("minecraft:item.spear.lunge_2"),
        except_attacker: false,
        volume: 1.0,
        pitch: 1.0,
    }));
    // Hungry survival players, gliders and swimmers do not lunge; creative ones always do.
    let lunges = |attacker: &StabAttacker| {
        stab(&world, attacker)
            .iter()
            .any(|e| matches!(e, AttackEffect::Impulse(_)))
    };
    let mut hungry = jabber(lunge.clone());
    hungry.food_level = 6;
    assert!(!lunges(&hungry));
    hungry.creative = true;
    assert!(lunges(&hungry));
    let mut gliding = jabber(lunge.clone());
    gliding.attacker.fall_flying = true;
    assert!(!lunges(&gliding));
    let mut swimming = jabber(lunge);
    swimming.attacker.in_water = true;
    assert!(!lunges(&swimming));
}

/// A bare living context.
struct NoCtx<'a> {
    world: &'a mut MemoryWorld,
    events: crate::living::LivingEvents,
}

impl LivingCtx for NoCtx<'_> {
    fn entity_id(&self) -> i32 {
        1
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        static EMPTY: std::sync::OnceLock<ItemStack> = std::sync::OnceLock::new();
        let _ = slot;
        EMPTY.get_or_init(|| ItemStack::EMPTY)
    }

    fn abilities(&self) -> crate::living::Abilities {
        crate::living::Abilities::default()
    }

    fn events(&mut self) -> &mut crate::living::LivingEvents {
        &mut self.events
    }

    fn is_player(&self) -> bool {
        true
    }
}

/// `ItemStack.onUseTick`: a consumable's active use also runs the kinetic weapon's per-tick
/// hit; the two components are not exclusive.
#[test]
fn a_consumable_use_runs_the_kinetic_weapon() {
    let kinetic = iron_spear()
        .get(ComponentType::KINETIC_WEAPON)
        .unwrap()
        .clone();
    let delay = match &kinetic {
        ComponentValue::KineticWeapon(kinetic) => kinetic.delay_ticks,
        other => panic!("{other:?}"),
    };
    let mut apple = tool("minecraft:apple", &[]);
    apple.set(ComponentType::KINETIC_WEAPON, kinetic);
    let duration = crate::interaction::item_use::use_duration(&apple).unwrap();
    let mut world = arena(&[]);
    let mut ctx = NoCtx {
        world: &mut world,
        events: crate::living::LivingEvents::new(),
    };
    let mut state = LivingState::new_player();
    state.use_state.start(
        crate::interaction::place_context::Hand::Main,
        apple.clone(),
        duration,
    );
    crate::interaction::item_use::on_use_tick(&mut state, &mut ctx, &apple, duration - delay);
    assert_eq!(state.weapons.kinetic_due, Some(delay));
}

/// A player is a stab target only of a player who may harm it (`PiercingWeapon.canHitEntity`);
/// a mob's stab knows no such rule.
#[test]
fn a_player_who_may_not_be_harmed_is_no_stab_target() {
    use crate::combat::harm::settings::{SETTINGS, arrange};

    for setting in SETTINGS {
        for creative in [false, true] {
            // No player of the arena's: the zombie takes the id the arena gives its Attacker
            // (real levels hand players and entities ids from one counter).
            let mut world = MemoryWorld::new();
            let (min_y, height) = (world.min_y(), world.height());
            world.context().entities.set_height(min_y, height);
            let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, Y, 3.5));
            let (own, other) = arrange(&mut world, setting);
            let mut attacker = standing(1000, Vec3::new(0.5, Y, 0.5));
            attacker.team = own;
            let mut victim = standing(1001, Vec3::new(3.5, Y, 0.5));
            victim.team = other;
            if creative {
                victim.game_mode = plank_types::GameMode::Creative;
            }
            world.add_player(attacker);
            world.add_player(victim);
            assert_eq!(
                can_hit(&world, 1000, EntityRef::Player(1001)),
                setting.allowed,
                "{} (creative victim: {creative})",
                setting.name
            );
            assert!(!can_hit(&world, 1000, EntityRef::Player(1000)), "itself");
            assert!(
                can_hit(&world, zombie, EntityRef::Player(1001)),
                "{}: a mob's stab",
                setting.name
            );
        }
    }
}
