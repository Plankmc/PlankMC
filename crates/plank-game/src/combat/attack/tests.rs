//! The melee resolver (M10 design D37; S16, S17, S18).

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::*;
use crate::combat::sweep;
use crate::entity::index::IndexEntry;
use crate::entity::mob::species::Species;
use crate::entity::static_entity::{armor_stand, place};
use crate::loot::tests::tool;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

/// A named change that breaks a predicate.
type Breaker = (&'static str, fn(&mut AttackerSnapshot));

fn item(name: &str) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

/// S16's Attacker: (0.5, -60, 0.5), yaw -90 (facing +x), standing, a diamond sword (7) at full
/// strength.
fn attacker() -> AttackerSnapshot {
    AttackerSnapshot {
        id: 1,
        pos: Vec3::new(0.5, -60.0, 0.5),
        yaw: -90.0,
        weapon: item("minecraft:diamond_sword"),
        attack_damage: 7.0,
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
    }
}

fn player_box(feet: Vec3) -> Aabb {
    PlayerFacts::standing(0, feet).bounding_box
}

/// S16's Victim at (2.5, -60, 0.5).
fn victim() -> TargetSnapshot {
    TargetSnapshot {
        target: EntityRef::Player(2),
        bounding_box: player_box(Vec3::new(2.5, -60.0, 0.5)),
        living: true,
        part: false,
        attackable: true,
        facts: None,
    }
}

fn sound(name: &str) -> AttackEffect {
    AttackEffect::Sound {
        sound: sound_id(name).unwrap(),
    }
}

fn hurt_amount(effects: &[AttackEffect]) -> Option<f32> {
    effects.iter().find_map(|e| match e {
        AttackEffect::Hurt { amount, .. } => Some(*amount),
        _ => None,
    })
}

fn sounds_of(effects: &[AttackEffect]) -> Vec<u32> {
    effects
        .iter()
        .filter_map(|e| match e {
            AttackEffect::Sound { sound } => Some(*sound),
            _ => None,
        })
        .collect()
}

fn resolve(attacker: &AttackerSnapshot) -> Vec<AttackEffect> {
    attack(attacker, &victim(), &mut JavaRandom::new(1))
}

/// S16/S17: base × (0.2 + 0.8 s²) in floats, the magic boost × s, a crit × 1.5 and the
/// `damage_type` source.
#[test]
fn damage_formula_cases() {
    // Full diamond sword: 7.
    assert_eq!(hurt_amount(&resolve(&attacker())), Some(7.0));
    // S17: k ticks after a punch with the sword's delay 12.5.
    let expected = [
        (0, 18.591_04_f32),
        (1, 18.519_36),
        (5, 17.515_84),
        (10, 14.648_641),
        (12, 13.000_001),
        (13, 13.0),
    ];
    // The sword's delay: 20 / (4 + the float modifier −2.4), a hair above 12.5.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float delay")]
    let delay = (1.0 / (4.0 + f64::from(-2.4_f32)) * 20.0) as f32;
    for (k, health) in expected {
        #[allow(clippy::cast_precision_loss, reason = "small tick counts")]
        let scale = ((k as f32 + 0.5) / delay).clamp(0.0, 1.0);
        let mut a = attacker();
        a.strength = scale;
        let amount = hurt_amount(&resolve(&a)).unwrap();
        assert_eq!(20.0 - amount, health, "k = {k}");
    }
    // The fist: 1.0 at full strength, 0.208 one tick (0.5 / 5) after a punch.
    let mut fist = attacker();
    fist.weapon = ItemStack::EMPTY;
    fist.attack_damage = 1.0;
    assert_eq!(hurt_amount(&resolve(&fist)), Some(1.0));
    fist.strength = 0.1;
    assert_eq!(20.0 - hurt_amount(&resolve(&fist)).unwrap(), 19.792);
    // Sharpness V: + 3 scaled by the strength (magic), added after the base scale.
    let mut sharp = attacker();
    sharp.weapon = tool("minecraft:diamond_sword", &[("sharpness", 5)]);
    assert_eq!(hurt_amount(&resolve(&sharp)), Some(10.0));
    sharp.strength = 0.5;
    assert_eq!(
        hurt_amount(&resolve(&sharp)),
        Some(7.0 * (0.2 + 0.5 * 0.5 * 0.8) + 3.0 * 0.5)
    );
    // A crit multiplies the base, not the magic: (7 × 1.5) + 3.
    sharp.strength = 1.0;
    sharp.fall_distance = 0.5;
    sharp.on_ground = false;
    assert_eq!(hurt_amount(&resolve(&sharp)), Some(13.5));
    // No damage at all: nothing happens.
    let mut nothing = attacker();
    nothing.attack_damage = 0.0;
    assert!(resolve(&nothing).is_empty());
    // The source.
    let source = damage_source(&attacker());
    assert_eq!(source.kind, "minecraft:player_attack");
    assert_eq!(source.direct, Some(EntityRef::Player(1)));
    assert_eq!(source.causing, Some(EntityRef::Player(1)));
    // A target that is not living is hurt and takes the post-attack effects and the
    // exhaustion, but costs the weapon no durability (`postHurtEnemy` is for the living).
    let mut target = victim();
    target.target = EntityRef::Stored(9);
    target.living = false;
    let effects = attack(&attacker(), &target, &mut JavaRandom::new(1));
    assert!(matches!(
        effects
            .iter()
            .find(|e| matches!(e, AttackEffect::Hurt { .. })),
        Some(AttackEffect::Hurt {
            target: EntityRef::Stored(9),
            ..
        })
    ));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, AttackEffect::PostAttack { .. }))
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, AttackEffect::WeaponDamage { .. }))
    );
    // M11a: a living stored target (a mob) is hurt like a player.
    target.living = true;
    let effects = attack(&attacker(), &target, &mut JavaRandom::new(1));
    assert!(effects.iter().any(|e| matches!(
        e,
        AttackEffect::Hurt {
            target: EntityRef::Stored(9),
            ..
        }
    )));
    let mut target = victim();
    target.attackable = false;
    assert!(attack(&attacker(), &target, &mut JavaRandom::new(1)).is_empty());
}

/// S18: every clause of `canCriticalAttack` alone breaks the crit; any positive fall distance
/// (1e-6) crits; below full strength never crits.
#[test]
fn crit_predicate_truth_table() {
    let falling = || {
        let mut a = attacker();
        a.fall_distance = 1.0e-6;
        a.on_ground = false;
        a
    };
    assert!(can_critical_attack(&falling(), &victim()));
    assert_eq!(hurt_amount(&resolve(&falling())), Some(10.5));
    let breakers: [Breaker; 7] = [
        ("fall distance 0", |a| a.fall_distance = 0.0),
        ("on the ground", |a| a.on_ground = true),
        ("climbing", |a| a.on_climbable = true),
        ("in water", |a| a.in_water = true),
        ("blind", |a| a.blind = true),
        ("passenger", |a| a.passenger = true),
        ("sprinting", |a| a.sprinting = true),
    ];
    for (name, breaker) in breakers {
        let mut a = falling();
        breaker(&mut a);
        assert!(!can_critical_attack(&a, &victim()), "{name}");
        assert_eq!(hurt_amount(&resolve(&a)), Some(7.0), "{name}");
    }
    let mut target = victim();
    target.living = false;
    assert!(!can_critical_attack(&falling(), &target));
    // Zero strength (ticker 2 of 12.5): weak, no crit (S18: 1.624).
    let mut weak = falling();
    weak.strength = 2.5 / 12.5;
    let effects = resolve(&weak);
    assert_eq!(hurt_amount(&effects), Some(7.0 * (0.2 + 0.2 * 0.2 * 0.8)));
    assert_eq!(sounds_of(&effects), [sound_id(sounds::WEAK).unwrap()]);
}

/// D37 (S16): the sweep needs full strength, no crit, no sprint knockback, the ground, a slow
/// lateral speed and a sword; victims are the players in the target's box inflated by
/// (1, 0.25, 1) strictly within 3 blocks of the attacker, never the attacker or the target.
#[test]
fn sweep_predicate_and_victims() {
    let swept = |a: &AttackerSnapshot| {
        resolve(a)
            .iter()
            .any(|e| matches!(e, AttackEffect::Sweep { .. }))
    };
    assert!(swept(&attacker()));
    let breakers: [Breaker; 6] = [
        ("weak", |a| a.strength = 0.9),
        ("crit", |a| {
            a.on_ground = false;
            a.fall_distance = 0.1;
        }),
        ("in the air", |a| a.on_ground = false),
        ("sprint knockback", |a| a.sprinting = true),
        ("fast", |a| a.known_lateral_speed_sqr = 0.07),
        ("axe", |a| a.weapon = item("minecraft:diamond_axe")),
    ];
    for (name, breaker) in breakers {
        let mut a = attacker();
        breaker(&mut a);
        assert!(!swept(&a), "{name}");
    }
    // Just below (2.5 × 0.1)² still sweeps.
    let mut a = attacker();
    a.known_lateral_speed_sqr = 0.0624;
    assert!(swept(&a));
    // k = 11 after a punch (s > 0.9) sweeps (S17).
    a.strength = 11.5 / 12.5;
    assert!(swept(&a));

    // The sweep effect: the sound, the victims, then the particle, instead of the strong sound.
    let effects = resolve(&attacker());
    let sweep_at = effects
        .iter()
        .position(|e| matches!(e, AttackEffect::Sweep { .. }))
        .unwrap();
    assert_eq!(effects[sweep_at - 1], sound(sounds::SWEEP));
    let AttackEffect::SweepParticle { dx, dz } = effects[sweep_at + 1] else {
        panic!("no particle after the sweep: {effects:?}");
    };
    assert!((dx - 1.0).abs() < 1e-6 && dz.abs() < 1e-6, "{dx} {dz}");
    assert_eq!(sounds_of(&effects), [sound_id(sounds::SWEEP).unwrap()]);
    let AttackEffect::Sweep { base, strength, .. } = &effects[sweep_at] else {
        unreachable!()
    };
    assert_eq!((*base, *strength), (7.0, 1.0));

    // S16's arena: Sweeper inside the inflated box 2.44 blocks away, Outsider inside the box
    // but 3.31 away, a spectator inside, a far player outside.
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(1, Vec3::new(0.5, -60.0, 0.5)));
    world.add_player(PlayerFacts::standing(2, Vec3::new(2.5, -60.0, 0.5)));
    world.add_player(PlayerFacts::standing(4, Vec3::new(2.5, -60.0, 1.9)));
    world.add_player(PlayerFacts::standing(5, Vec3::new(3.5, -60.0, -0.9)));
    let mut spectator = PlayerFacts::standing(6, Vec3::new(2.0, -60.0, 0.0));
    spectator.spectator = true;
    world.add_player(spectator);
    world.add_player(PlayerFacts::standing(7, Vec3::new(8.5, -60.0, 0.5)));
    let target_box = victim().bounding_box;
    let found = sweep::victims(&world, 1, IndexEntry::Player(2), &target_box);
    assert_eq!(found, [IndexEntry::Player(4)]);
    // The radius is measured from the attacker: an attacker standing farther keeps nobody.
    let mut far = world.players().to_vec();
    far[0].feet = Vec3::new(-1.5, -60.0, 0.5);
    world.set_players(far);
    assert!(sweep::victims(&world, 1, IndexEntry::Player(2), &target_box).is_empty());
}

/// M11a: a mob inside the inflated box within 3 blocks of the attacker is a sweep victim; one
/// farther away is spared, like a player.
#[test]
fn sweep_reaches_mobs() {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(1, Vec3::new(0.5, -60.0, 0.5)));
    world.add_player(PlayerFacts::standing(2, Vec3::new(2.5, -60.0, 0.5)));
    let zombie = i32::from(plank_data::entities::entity_type_id("minecraft:zombie").unwrap());
    let mut random = JavaRandom::new(3);
    let near =
        crate::entity::mob::spawn::construct(100, zombie, Vec3::new(2.5, -60.0, 1.9), &mut random);
    let far =
        crate::entity::mob::spawn::construct(101, zombie, Vec3::new(3.5, -60.0, -0.9), &mut random);
    let near = world.context().entities.add(near);
    let _far = world.context().entities.add(far);
    let target_box = victim().bounding_box;
    let found = sweep::victims(&world, 1, IndexEntry::Player(2), &target_box);
    assert_eq!(found, [IndexEntry::Entity(near)]);
}

/// V1: `TamableAnimal.considersEntityAsAlly` compares the other entity with the ROOT owner
/// only, then asks that one: a wolf owned by a wolf owned by the player is not allied to the
/// middle wolf (the player has no team), but is allied to the player.
#[test]
fn alliance_asks_only_the_root_owner() {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(1, Vec3::new(0.5, -60.0, 0.5)));
    let middle = add_tamed_wolf(&mut world, 100, 1, Vec3::new(3.5, -60.0, 2.5));
    let middle_uuid = world.context_ref().entities.get(middle).unwrap().base.uuid;
    let outer = add_tamed_wolf(&mut world, 101, middle_uuid, Vec3::new(3.5, -60.0, 3.5));
    assert!(
        !sweep::is_allied_to(
            &world,
            IndexEntry::Entity(outer),
            IndexEntry::Entity(middle)
        ),
        "the middle owner is not the root owner"
    );
    assert!(sweep::is_allied_to(
        &world,
        IndexEntry::Entity(outer),
        IndexEntry::Player(1)
    ));
}

/// Adds a wolf owned by `owner` at `at`, returning its entity id.
fn add_tamed_wolf(world: &mut MemoryWorld, id: i32, owner: u128, at: Vec3) -> i32 {
    let wolf_type = i32::from(plank_data::entities::entity_type_id("minecraft:wolf").unwrap());
    let mut random = JavaRandom::new(i64::from(id));
    let record = crate::entity::mob::spawn::construct(id, wolf_type, at, &mut random);
    let id = world.context().entities.add(record);
    let entity = world.context().entities.get_mut(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a wolf is a mob");
    };
    let Species::Wolf(wolf) = &mut mob.species else {
        panic!("a wolf species");
    };
    wolf.tame.set_owner(Some(owner));
    id
}

/// V1: `isAlliedTo` spares allies in both directions: a team mate (whatever the team's
/// friendly fire), the attacker's own wolf and a team mate's wolf, while a stranger's wolf,
/// a stranger and a normal armor stand are victims; only a marker stand is skipped, and the
/// 3-block radius still applies to stands.
#[test]
fn sweep_spares_allies_and_only_marker_stands() {
    for friendly_fire in [false, true] {
        let mut world = MemoryWorld::new();
        let mut board = crate::scoreboard::Scoreboard::new();
        let mut red = crate::scoreboard::Team::new("red");
        red.friendly_fire = friendly_fire;
        board.add_team(red);
        board.join_team("Attacker", "red");
        board.join_team("Mate", "red");
        let teams = crate::scoreboard::TeamRules::from_scoreboard(&board);
        let (attacker_team, mate_team) = (teams.member_id("Attacker"), teams.member_id("Mate"));
        world.context().teams = teams;

        let mut attacker = PlayerFacts::standing(1, Vec3::new(0.5, -60.0, 0.5));
        attacker.team = attacker_team;
        world.add_player(attacker);
        world.add_player(PlayerFacts::standing(2, Vec3::new(2.5, -60.0, 0.5)));
        let mut mate = PlayerFacts::standing(4, Vec3::new(2.5, -60.0, 1.9));
        mate.team = mate_team;
        world.add_player(mate);
        world.add_player(PlayerFacts::standing(7, Vec3::new(2.5, -60.0, -0.9)));

        // The attacker's own wolf, a team mate's wolf, a stranger's wolf.
        let own_wolf = add_tamed_wolf(&mut world, 100, 1, Vec3::new(2.5, -60.0, 1.2));
        let mate_wolf = add_tamed_wolf(&mut world, 101, 4, Vec3::new(2.5, -60.0, -0.5));
        let foreign_wolf = add_tamed_wolf(&mut world, 102, 7, Vec3::new(2.0, -60.0, 1.5));

        let stand = |world: &mut MemoryWorld, at: Vec3, marker: bool| {
            let mut raw = armor_stand::new_raw(at, 0.0, None);
            if marker {
                raw.insert("Marker", true);
            }
            place::spawn(world, raw).unwrap()
        };
        let marker = stand(&mut world, Vec3::new(2.0, -60.0, 0.5), true);
        let normal = stand(&mut world, Vec3::new(2.5, -60.0, 0.9), false);
        // Its box reaches the area but its feet are 3 blocks or more away.
        let far = stand(&mut world, Vec3::new(3.5, -60.0, 0.9), false);

        let target_box = victim().bounding_box;
        let found = sweep::victims(&world, 1, IndexEntry::Player(2), &target_box);
        let has = |entry: IndexEntry| found.contains(&entry);
        assert!(
            !has(IndexEntry::Player(4)),
            "team mate, friendly fire {friendly_fire}"
        );
        assert!(!has(IndexEntry::Entity(own_wolf)), "own wolf");
        assert!(!has(IndexEntry::Entity(mate_wolf)), "team mate's wolf");
        assert!(has(IndexEntry::Entity(foreign_wolf)), "stranger's wolf");
        assert!(has(IndexEntry::Player(7)), "stranger");
        assert!(!has(IndexEntry::Entity(marker)), "marker stand");
        assert!(has(IndexEntry::Entity(normal)), "normal stand");
        assert!(!has(IndexEntry::Entity(far)), "stand beyond 3 blocks");
    }
}

/// S16: a sprinting full-strength hit plays `attack.knockback` before the hurt, knocks back
/// by an extra 0.5 along the yaw, never sweeps and ends with `attack.strong`.
#[test]
fn sprint_knockback_sound_first() {
    let mut a = attacker();
    a.sprinting = true;
    let effects = resolve(&a);
    assert_eq!(effects[0], sound(sounds::KNOCKBACK));
    assert!(matches!(effects[1], AttackEffect::Hurt { amount, .. } if amount == 7.0));
    let AttackEffect::Knockback {
        target,
        strength,
        x,
        z,
    } = effects[2]
    else {
        panic!("no extra knockback: {effects:?}");
    };
    assert_eq!((target, strength), (EntityRef::Player(2), 0.5));
    // Facing +x: sin(-90°) = -1, so the victim moves away from the attacker along +x.
    assert!((x + 1.0).abs() < 1e-6 && z.abs() < 1e-6, "{x} {z}");
    assert_eq!(effects[3], AttackEffect::AttackerSlowdown);
    assert_eq!(
        effects[4],
        AttackEffect::SyncVictimMotion {
            target: EntityRef::Player(2)
        }
    );
    assert_eq!(
        sounds_of(&effects),
        [
            sound_id(sounds::KNOCKBACK).unwrap(),
            sound_id(sounds::STRONG).unwrap()
        ]
    );
    // A sprint below full strength is no sprint knockback: no sound, no extra knockback.
    a.strength = 0.5;
    let effects = resolve(&a);
    assert!(!effects.iter().any(|e| matches!(
        e,
        AttackEffect::Knockback { .. } | AttackEffect::AttackerSlowdown
    )));
    assert_eq!(sounds_of(&effects), [sound_id(sounds::WEAK).unwrap()]);
    // Knockback II adds 2 to the attribute: (0 + 2) / 2 = 1 without sprinting.
    let mut knock = attacker();
    knock.weapon = tool("minecraft:diamond_sword", &[("knockback", 2)]);
    assert!(
        resolve(&knock)
            .iter()
            .any(|e| matches!(e, AttackEffect::Knockback { strength, .. } if *strength == 1.0))
    );
}

/// D37: a crit plays `attack.crit` and `animate` 1 of the target; a magic boost adds
/// `animate` 2; the tail is the post-attack effects, the weapon's durability, the indicators,
/// the exhaustion and the refused hit's `nodamage`.
#[test]
fn animate_crit_and_magic() {
    let mut a = attacker();
    a.weapon = tool("minecraft:diamond_sword", &[("sharpness", 1)]);
    a.on_ground = false;
    a.fall_distance = 0.25;
    let effects = resolve(&a);
    let target = EntityRef::Player(2);
    let tail: Vec<&AttackEffect> = effects
        .iter()
        .skip_while(|e| !matches!(e, AttackEffect::SyncVictimMotion { .. }))
        .collect();
    assert_eq!(
        tail,
        [
            &AttackEffect::SyncVictimMotion { target },
            &sound(sounds::CRIT),
            &AttackEffect::Animate { target, action: 1 },
            &AttackEffect::Animate { target, action: 2 },
            &AttackEffect::PostAttack {
                target,
                source: damage_source(&a)
            },
            &AttackEffect::WeaponDamage { amount: 1 },
            &AttackEffect::DamageIndicators {
                target,
                pos: mid_height(&victim().bounding_box)
            },
            &AttackEffect::Exhaustion(0.1),
            &AttackEffect::NoDamage,
        ]
    );
    let pos = mid_height(&victim().bounding_box);
    // S16's indicators: y − 60 + 0.9f exactly.
    assert_eq!(pos, Vec3::new(2.5, -60.0 + f64::from(0.9_f32), 0.5));
    // Neither crit nor sweep nor magic: one strong sound, no animate; the fist costs no
    // durability.
    let mut fist = attacker();
    fist.weapon = ItemStack::EMPTY;
    fist.attack_damage = 1.0;
    let effects = resolve(&fist);
    assert!(!effects.iter().any(|e| matches!(
        e,
        AttackEffect::Animate { .. } | AttackEffect::WeaponDamage { .. }
    )));
    assert_eq!(sounds_of(&effects), [sound_id(sounds::STRONG).unwrap()]);
    assert_eq!(strength_sound(1.0), sound_id(sounds::STRONG));
    assert_eq!(strength_sound(0.9), sound_id(sounds::WEAK));
    // An axe's weapon component costs 2.
    assert_eq!(weapon_damage(&item("minecraft:diamond_axe")), Some(2));
}

/// M11a: a mob target's facts reach the damage enchantments: Smite V adds 12.5 against a
/// zombie and nothing against a cow (or when only the reference is known).
#[test]
fn smite_reads_the_mob_target_type() {
    let mut attacker = attacker();
    attacker.weapon = tool("minecraft:diamond_sword", &[("smite", 5)]);
    let against = |type_name: Option<&str>| {
        let mut target = victim();
        target.target = EntityRef::Stored(9);
        target.facts = type_name.map(|name| {
            let mut facts = crate::enchant::condition::EntityFacts::of_ref(target.target);
            facts.type_id =
                crate::entity::types::type_id(name).and_then(|id| u32::try_from(id).ok());
            facts
        });
        hurt_amount(&attack(&attacker, &target, &mut JavaRandom::new(1))).unwrap()
    };
    let plain = against(None);
    assert_eq!(against(Some("minecraft:cow")), plain);
    assert_eq!(against(Some("minecraft:zombie")), plain + 12.5);
}
