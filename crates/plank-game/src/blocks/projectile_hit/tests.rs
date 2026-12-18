//! The blocks' projectile reactions (M10b design B38, B38a, B39; package PB): target power and
//! timing (X1 S8), TNT, campfires and candles lit by burning projectiles, chorus flowers and
//! decorated pots behind `may_break`, dripstone and tridents, bells, amethyst, big dripleaf,
//! and wooden buttons held by arrows.

use plank_types::{BlockPos, GameMode, Vec3};

use super::*;
use crate::blocks::families::state::get as get_property;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::entity::projectile::Projectile;
use crate::entity::{Entity, EntityBase, RemovalReason, add_fresh_entity, remove_entity};
use crate::redstone::interact::testing::{clear_events, p, s, set, sounds, sw};
use crate::redstone::signal::has_neighbor_signal;
use crate::world::PlayerFacts;
use crate::world::block_events::BlockEventRecord;
use crate::world::events::WorldEvent;
use crate::world::memory::{MemoryPlayers, MemoryWorld};

// =============================================================================================
// Helpers
// =============================================================================================

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world
}

/// A projectile of type `name` at `pos` with `motion`, added to the world.
fn projectile(world: &mut MemoryWorld, name: &str, pos: Vec3, motion: Vec3) -> i32 {
    let type_id = types::type_id(name).unwrap();
    let info = types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let mut base = EntityBase::new(
        id,
        0x7000 + u128::from(id.unsigned_abs()),
        type_id,
        pos,
        info.width,
        info.height,
    );
    base.motion = motion;
    let entity = Entity {
        base,
        kind: EntityKind::Projectile(Box::new(Projectile::for_type(name).unwrap())),
    };
    add_fresh_entity(world, entity)
}

/// The facts of a projectile that hit with nothing special: an arrow (or a snowball), no
/// owner, not burning, slow, allowed to interact and to break.
fn plain(is_arrow: bool) -> ProjectileFacts {
    let name = if is_arrow {
        "minecraft:arrow"
    } else {
        "minecraft:snowball"
    };
    ProjectileFacts {
        id: 9999,
        type_id: types::type_id(name).unwrap(),
        owner: None,
        owner_is_player: false,
        burning: false,
        speed: 0.5,
        may_interact: true,
        may_break: true,
        is_arrow,
    }
}

fn burning() -> ProjectileFacts {
    ProjectileFacts {
        burning: true,
        ..plain(true)
    }
}

/// A hit on `face` of the block at `pos`, at `location`.
fn hit_at(pos: BlockPos, face: Direction, location: Vec3) -> Hit {
    Hit {
        pos,
        face,
        location,
        inside: false,
    }
}

/// A hit on the centre of `face` of the block at `pos`.
fn centre_hit(pos: BlockPos, face: Direction) -> Hit {
    let [sx, sy, sz] = crate::blocks::families::state::step(face).map(f64::from);
    let location = Vec3::new(
        f64::from(pos.x) + 0.5 + 0.5 * sx,
        f64::from(pos.y) + 0.5 + 0.5 * sy,
        f64::from(pos.z) + 0.5 + 0.5 * sz,
    );
    hit_at(pos, face, location)
}

/// Runs the behaviour's `on_projectile_hit` for the block at `hit.pos` (the families
/// routing).
fn react(world: &mut MemoryWorld, hit: &Hit, facts: &ProjectileFacts) {
    let state = world.state(hit.pos);
    let behaviour = world.behaviour();
    behaviour.on_projectile_hit(world, state, hit, facts);
}

/// The behaviour's `entity_inside` of the block at `pos` for record `entity`.
fn entity_inside(world: &mut MemoryWorld, pos: BlockPos, entity: i32) {
    let state = world.state(pos);
    let behaviour = world.behaviour();
    let mut collector = InsideEffectCollector::new();
    behaviour.entity_inside(
        world,
        state,
        pos,
        EntityRef::Stored(entity),
        true,
        &mut collector,
    );
}

fn power(world: &MemoryWorld, pos: BlockPos) -> i32 {
    get_int(world.state(pos), "power").unwrap()
}

fn sound_names(world: &MemoryWorld) -> Vec<String> {
    sounds(world).into_iter().map(|heard| heard.name).collect()
}

fn set_owner(world: &mut MemoryWorld, id: i32, owner: u128) {
    projectile::get_mut(world, id).unwrap().common.owner = Some(owner);
}

fn set_fire(world: &mut MemoryWorld, id: i32, ticks: i32) {
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .remaining_fire_ticks = ticks;
}

// =============================================================================================
// Target blocks
// =============================================================================================

/// B38a (X1 S8): the nine observed points on a target's west face (hit locations built as the
/// clip returns them, so `y + 0.1` carries its float noise and gives 4), and the formula on
/// the other axes.
#[test]
fn target_power_formula_s8() {
    let (x, y, z) = (10.0, -59.0, 3.0);
    let cases = [
        ((0.5, 0.5), 15),
        ((0.5, 0.75), 8),
        ((0.5, 0.95), 2),
        ((0.3, 0.5), 9),
        ((0.3, 0.75), 8),
        ((0.3, 0.95), 2),
        ((0.1, 0.5), 4),
        ((0.1, 0.75), 4),
        ((0.02, 0.98), 1),
    ];
    for ((fy, fz), expected) in cases {
        let location = Vec3::new(x, y + fy, z + fz);
        assert_eq!(
            target_power(Direction::West, location),
            expected,
            "({fy}, {fz})"
        );
    }
    // The top face reads x and z; the north face x and y; a corner hit is still 1.
    assert_eq!(target_power(Direction::Up, Vec3::new(0.5, 65.0, 0.75)), 8);
    assert_eq!(
        target_power(Direction::North, Vec3::new(0.5, 64.5, 0.0)),
        15
    );
    assert_eq!(target_power(Direction::Down, Vec3::new(0.0, 64.0, 1.0)), 1);
}

/// B38a (X1 S8): an arrow's hit holds the power 20 ticks, any other projectile's 8; the power
/// is a signal to every side (a neighbour sees it), and the tick writes 0.
#[test]
fn target_hold_20_or_8() {
    for (is_arrow, ticks) in [(true, TARGET_ARROW_TICKS), (false, TARGET_OTHER_TICKS)] {
        let mut world = world();
        let target = p(0, 64, 0);
        set(&mut world, target, s("target"));
        react(
            &mut world,
            &centre_hit(target, Direction::West),
            &plain(is_arrow),
        );
        assert_eq!(power(&world, target), 15);
        let behaviour = world.behaviour();
        let state = world.state(target);
        assert!(behaviour.is_signal_source(state));
        for direction in Direction::ALL {
            assert_eq!(behaviour.signal(&world, state, target, direction), 15);
            assert_eq!(behaviour.direct_signal(&world, state, target, direction), 0);
        }
        assert!(has_neighbor_signal(&world, p(1, 64, 0)));
        world.step(u32::try_from(ticks - 1).unwrap());
        assert_eq!(power(&world, target), 15, "arrow {is_arrow}");
        world.step(1);
        assert_eq!(power(&world, target), 0, "arrow {is_arrow}");
        assert!(!has_neighbor_signal(&world, p(1, 64, 0)));
    }
}

/// A player's arrow hitting a target awards the `target_hit` statistic and fires
/// `target_hit` with the signal and the projectile (its distance from the player).
#[test]
fn target_hit_awards_its_trigger_and_statistic() {
    let mut world = world();
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    world.add_player(PlayerFacts::standing(500, Vec3::new(40.5, 64.0, 0.5)));
    let target = p(0, 64, 0);
    set(&mut world, target, s("target"));
    let arrow_id = projectile(
        &mut world,
        "minecraft:arrow",
        Vec3::new(0.5, 64.5, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    let mut facts = plain(true);
    facts.id = arrow_id;
    facts.owner = Some(crate::entity::EntityRef::Player(500));
    facts.owner_is_player = true;
    react(&mut world, &centre_hit(target, Direction::Up), &facts);
    assert_eq!(power(&world, target), 15);
    let recorded = awards.facts.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let (player, trigger, facts) = &recorded[0];
    assert_eq!((*player, *trigger), (500, "minecraft:target_hit"));
    assert_eq!(facts.signal_strength, Some(15));
    let projectile = facts.projectile.as_ref().expect("the projectile fact");
    assert_eq!(projectile.entity_type, "minecraft:arrow");
    let delta = projectile.distance_delta.expect("the distance delta");
    assert!(delta.x.abs() >= 30.0, "horizontal distance {delta:?}");
    let log = awards.log.lock().unwrap().clone();
    assert!(
        log.contains(&format!("stat:500:{}:1", crate::award::stat::TARGET_HIT)),
        "{log:?}"
    );
}

/// B38a (X1 S8): a second hit while the reset is scheduled changes nothing (power and reset
/// time stay); a target placed powered resets at once.
#[test]
fn target_second_hit_ignored() {
    let mut world = world();
    let target = p(0, 64, 0);
    set(&mut world, target, s("target"));
    react(&mut world, &centre_hit(target, Direction::Up), &plain(true));
    world.step(5);
    let edge = hit_at(target, Direction::Up, Vec3::new(0.02, 65.0, 0.5));
    react(&mut world, &edge, &plain(false));
    assert_eq!(power(&world, target), 15);
    world.step(14);
    assert_eq!(power(&world, target), 15);
    world.step(1);
    assert_eq!(power(&world, target), 0);
    // After the reset a new hit counts again.
    react(&mut world, &edge, &plain(false));
    assert_eq!(power(&world, target), 1);
    // `onPlace`: a powered target placed where another block was goes back to 0.
    let placed = p(5, 64, 0);
    set(&mut world, placed, sw("target", &[("power", "7")]));
    assert_eq!(power(&world, placed), 0);
}

// =============================================================================================
// TNT, campfires, candles
// =============================================================================================

/// B38: a burning arrow primes TNT with its player owner (the TNT's `owner` is the player's
/// UUID) and removes the block; a cold one, one inside the owner's spawn protection, or
/// `tnt_explodes` off do nothing; an adventure owner needs an arrow that can break TNT; an
/// ownerless burning projectile primes with no owner.
#[test]
fn burning_projectile_primes_tnt_with_owner() {
    let mut world = world();
    world.add_player(PlayerFacts::standing(500, Vec3::new(0.5, 64.0, 5.5)));
    let players: MemoryPlayers = world.memory_players().clone();
    let tnt_pos = p(0, 64, 0);
    world.put(tnt_pos, s("tnt"));
    let arrow = projectile(
        &mut world,
        "minecraft:arrow",
        Vec3::new(0.5, 65.0, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    set_owner(&mut world, arrow, 500);
    let hit = centre_hit(tnt_pos, Direction::Up);
    let survival = GameMode::Survival;
    // Cold: nothing.
    hit_block(&mut world, &players, arrow, &hit, None, survival);
    assert_eq!(world.state(tnt_pos), s("tnt"));
    // Burning but inside the owner's spawn protection: nothing.
    set_fire(&mut world, arrow, 100);
    let protection = SpawnProtection {
        spawn: p(0, 64, 0),
        radius: 16,
        any_ops: true,
        is_op: false,
        in_spawn_dimension: true,
    };
    hit_block(
        &mut world,
        &players,
        arrow,
        &hit,
        Some(&protection),
        survival,
    );
    assert_eq!(world.state(tnt_pos), s("tnt"));
    // `tnt_explodes` off: nothing.
    world.context().rules.tnt_explodes = false;
    hit_block(&mut world, &players, arrow, &hit, None, survival);
    assert_eq!(world.state(tnt_pos), s("tnt"));
    world.context().rules.tnt_explodes = true;
    // An adventure owner with a plain arrow: refused.
    let mut adventure = PlayerFacts::standing(500, Vec3::new(0.5, 64.0, 5.5));
    adventure.game_mode = GameMode::Adventure;
    world.add_player(adventure);
    hit_block(&mut world, &players, arrow, &hit, None, survival);
    assert_eq!(world.state(tnt_pos), s("tnt"));
    // A survival owner: primed with the owner, the block removed.
    world.add_player(PlayerFacts::standing(500, Vec3::new(0.5, 64.0, 5.5)));
    hit_block(&mut world, &players, arrow, &hit, None, survival);
    assert_eq!(world.state(tnt_pos), 0);
    let primed = |world: &MemoryWorld| -> Vec<_> {
        world
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::PrimedTnt(tnt) => Some((entity.base.pos, tnt.owner, tnt.owner_ref)),
                _ => None,
            })
            .collect()
    };
    let at = Vec3::new(0.5, 64.0, 0.5);
    assert_eq!(
        primed(&world),
        [(at, Some(500), Some(EntityRef::Player(500)))]
    );
    // An ownerless burning snowball primes with no owner.
    world.put(tnt_pos, s("tnt"));
    let facts = ProjectileFacts {
        is_arrow: false,
        ..burning()
    };
    react(&mut world, &hit, &facts);
    assert_eq!(world.state(tnt_pos), 0);
    assert_eq!(primed(&world).len(), 2);
    assert!(primed(&world).contains(&(at, None, None)));
}

/// B38: a burning projectile lights an unlit campfire (when it may interact and it is not
/// waterlogged), candles (not waterlogged) and candle cakes, with flags 11; a cold one does
/// nothing.
#[test]
fn burning_lights_campfire_and_candles() {
    type Case = (&'static str, &'static [(&'static str, &'static str)], bool);
    let mut world = world();
    let cases: [Case; 8] = [
        ("campfire", &[("lit", "false")], true),
        ("soul_campfire", &[("lit", "false")], true),
        (
            "campfire",
            &[("lit", "false"), ("waterlogged", "true")],
            false,
        ),
        ("candle", &[("lit", "false")], true),
        ("red_candle", &[("lit", "false"), ("candles", "3")], true),
        (
            "candle",
            &[("lit", "false"), ("waterlogged", "true")],
            false,
        ),
        ("candle_cake", &[("lit", "false")], true),
        ("blue_candle_cake", &[("lit", "false")], true),
    ];
    for (i, (name, properties, lights)) in cases.into_iter().enumerate() {
        let pos = p(i32::try_from(i).unwrap() * 2, 64, 0);
        world.put(pos, sw(name, properties));
        let hit = centre_hit(pos, Direction::Up);
        react(&mut world, &hit, &plain(true));
        assert!(!get_bool(world.state(pos), "lit"), "cold: {name}");
        react(&mut world, &hit, &burning());
        assert_eq!(
            get_bool(world.state(pos), "lit"),
            lights,
            "{name} {properties:?}"
        );
    }
    // A campfire needs `may_interact`; a candle does not.
    let campfire = p(0, 64, 4);
    let candle = p(2, 64, 4);
    world.put(campfire, sw("campfire", &[("lit", "false")]));
    world.put(candle, sw("candle", &[("lit", "false")]));
    let refused = ProjectileFacts {
        may_interact: false,
        ..burning()
    };
    react(&mut world, &centre_hit(campfire, Direction::Up), &refused);
    react(&mut world, &centre_hit(candle, Direction::Up), &refused);
    assert!(!get_bool(world.state(campfire), "lit"));
    assert!(get_bool(world.state(candle), "lit"));
}

// =============================================================================================
// Breaking: chorus flowers, decorated pots, dripstone
// =============================================================================================

/// B38: a chorus flower and a decorated pot break (drops, the projectile as breaker; the pot
/// cracked first) only when the projectile may interact and may break: with
/// `projectiles_can_break_blocks` off, `may_break` is false and nothing happens.
#[test]
fn chorus_and_pot_need_may_break() {
    let mut world = world();
    let players = MemoryPlayers::new();
    let chorus = p(0, 64, 0);
    let pot = p(3, 64, 0);
    world.put(p(0, 63, 0), s("end_stone"));
    world.put(chorus, s("chorus_flower"));
    set(&mut world, pot, s("decorated_pot"));
    let arrow = projectile(
        &mut world,
        "minecraft:arrow",
        Vec3::new(0.5, 66.0, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    let survival = GameMode::Survival;
    world.context().rules.projectiles_can_break_blocks = false;
    for pos in [chorus, pot] {
        let read = facts(&world, &players, arrow, pos, None, survival).unwrap();
        assert!(read.may_interact && !read.may_break);
        let hit = centre_hit(pos, Direction::Up);
        hit_block(&mut world, &players, arrow, &hit, None, survival);
    }
    assert_eq!(world.state(chorus), s("chorus_flower"));
    assert_eq!(world.state(pot), s("decorated_pot"));
    // The rule on: both break with drops, the arrow as breaker; the pot cracked first.
    world.context().rules.projectiles_can_break_blocks = true;
    clear_events(&mut world);
    for pos in [chorus, pot] {
        let hit = centre_hit(pos, Direction::Up);
        hit_block(&mut world, &players, arrow, &hit, None, survival);
        assert_eq!(world.state(pos), 0);
    }
    let drops: Vec<_> = world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            WorldEvent::DropResources {
                pos,
                state,
                breaker,
                ..
            } => Some((*pos, *state, *breaker)),
            _ => None,
        })
        .collect();
    assert_eq!(
        drops,
        [
            (chorus, s("chorus_flower"), Some(arrow)),
            (
                pot,
                sw("decorated_pot", &[("cracked", "true")]),
                Some(arrow)
            ),
        ]
    );
    // A projectile that may not interact breaks nothing.
    world.put(chorus, s("chorus_flower"));
    let refused = ProjectileFacts {
        may_interact: false,
        ..plain(true)
    };
    react(&mut world, &centre_hit(chorus, Direction::Up), &refused);
    assert_eq!(world.state(chorus), s("chorus_flower"));
}

/// B38: pointed dripstone (and sulfur spikes) break only under a trident faster than 0.6 that
/// may interact and break; an arrow or a slow trident does nothing.
#[test]
fn dripstone_trident_over_06() {
    let mut world = world();
    let trident_type = types::type_id("minecraft:trident").unwrap();
    let trident = |speed: f64| ProjectileFacts {
        type_id: trident_type,
        speed,
        ..plain(true)
    };
    let tip = sw(
        "pointed_dripstone",
        &[("vertical_direction", "down"), ("thickness", "tip")],
    );
    let pos = p(0, 64, 0);
    world.put(p(0, 65, 0), s("stone"));
    world.put(pos, tip);
    let hit = centre_hit(pos, Direction::Down);
    let fast_arrow = ProjectileFacts {
        speed: 2.0,
        ..plain(true)
    };
    react(&mut world, &hit, &fast_arrow);
    react(&mut world, &hit, &trident(DRIPSTONE_BREAK_SPEED));
    let no_break = ProjectileFacts {
        may_break: false,
        ..trident(2.0)
    };
    react(&mut world, &hit, &no_break);
    assert_eq!(world.state(pos), tip);
    react(&mut world, &hit, &trident(0.61));
    assert_eq!(world.state(pos), 0);
    // The sulfur spike is a speleothem too.
    let spike = p(4, 64, 0);
    world.put(p(4, 65, 0), s("stone"));
    let spike_state = sw(
        "sulfur_spike",
        &[("vertical_direction", "down"), ("thickness", "tip")],
    );
    world.put(spike, spike_state);
    assert!(reacts(spike_state));
    react(
        &mut world,
        &centre_hit(spike, Direction::Down),
        &trident(1.0),
    );
    assert_eq!(world.state(spike), 0);
}

// =============================================================================================
// Bells, amethyst, big dripleaf
// =============================================================================================

/// B38: a projectile rings a bell towards the hit face when the face is one the attachment
/// exposes (a floor bell along its facing axis, below 0.8124 of the block); other faces and
/// the top do not ring it.
#[test]
fn bell_rings_from_hit_face() {
    let mut world = world();
    world.put(p(0, 63, 0), s("stone"));
    let bell = p(0, 64, 0);
    set(
        &mut world,
        bell,
        sw("bell", &[("attachment", "floor"), ("facing", "north")]),
    );
    clear_events(&mut world);
    let ring = |direction: Direction| BlockEventRecord {
        pos: bell,
        block: crate::world::block_id(s("bell")),
        b0: crate::redstone::bell::EVENT_RING,
        b1: i32::try_from(direction.ordinal()).unwrap(),
    };
    // Across the facing axis, on top, or too high: nothing.
    react(&mut world, &centre_hit(bell, Direction::East), &plain(true));
    react(&mut world, &centre_hit(bell, Direction::Up), &plain(true));
    let high = hit_at(bell, Direction::South, Vec3::new(0.5, 64.9, 1.0));
    react(&mut world, &high, &plain(true));
    assert!(world.context_ref().block_events.records().is_empty());
    assert!(sounds(&world).is_empty());
    // The south face rings it towards the south, volume 2.
    react(
        &mut world,
        &centre_hit(bell, Direction::South),
        &plain(false),
    );
    assert_eq!(
        world.context_ref().block_events.records(),
        [ring(Direction::South)]
    );
    let heard = sounds(&world);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].name, "minecraft:block.bell.use");
    assert!((heard[0].volume - 2.0).abs() < f32::EPSILON);
}

/// B38: any projectile on the amethyst family plays `block.amethyst_block.chime` (volume 1,
/// pitch `0.5 + nextFloat × 1.2` from the level random).
#[test]
fn amethyst_chime_level_random() {
    let mut world = world();
    let blocks = [
        "amethyst_block",
        "budding_amethyst",
        "amethyst_cluster",
        "large_amethyst_bud",
        "medium_amethyst_bud",
        "small_amethyst_bud",
    ];
    for (i, name) in blocks.into_iter().enumerate() {
        let pos = p(i32::try_from(i).unwrap() * 2, 64, 0);
        world.put(pos, s(name));
        clear_events(&mut world);
        let mut random = world.context_ref().random.clone();
        let expected = 0.5 + random.next_float() * 1.2;
        react(&mut world, &centre_hit(pos, Direction::Up), &plain(true));
        let heard = sounds(&world);
        assert_eq!(heard.len(), 1, "{name}");
        assert_eq!(heard[0].name, "minecraft:block.amethyst_block.chime");
        assert!((heard[0].volume - 1.0).abs() < f32::EPSILON);
        assert!((heard[0].pitch - expected).abs() < f32::EPSILON);
        assert_eq!(world.context_ref().random, random);
    }
    assert!(!reacts(s("stone")));
}

/// B38: a projectile tilts a big dripleaf fully at once (tilt-down sound), and it resets 100
/// ticks later (tilt-up sound); its stem does not react.
#[test]
fn dripleaf_full_tilt() {
    let mut world = world();
    let leaf = p(0, 64, 0);
    world.put(p(0, 63, 0), s("clay"));
    world.put(leaf, s("big_dripleaf"));
    react(&mut world, &centre_hit(leaf, Direction::Up), &plain(false));
    assert_eq!(get_property(world.state(leaf), "tilt"), Some("full"));
    assert_eq!(
        sound_names(&world),
        ["minecraft:block.big_dripleaf.tilt_down"]
    );
    world.step(99);
    assert_eq!(get_property(world.state(leaf), "tilt"), Some("full"));
    world.step(1);
    assert_eq!(get_property(world.state(leaf), "tilt"), Some("none"));
    assert_eq!(
        sound_names(&world),
        [
            "minecraft:block.big_dripleaf.tilt_down",
            "minecraft:block.big_dripleaf.tilt_up"
        ]
    );
    assert!(!reacts(s("big_dripleaf_stem")));
}

// =============================================================================================
// Buttons (B39)
// =============================================================================================

/// B39: an arrow inside a wooden button presses it (through the behaviour's `entity_inside`,
/// click-on for everyone) and holds it while it stays: each 30-tick re-check finds it; once
/// it is gone the next check releases it (click-off). A snowball presses nothing; a trident
/// (an `AbstractArrow`) does.
#[test]
fn wooden_button_held_by_arrow() {
    let mut world = world();
    world.put(p(0, 63, 0), s("stone"));
    let button = p(0, 64, 0);
    world.put(button, sw("oak_button", &[("face", "floor")]));
    let arrow = projectile(
        &mut world,
        "minecraft:arrow",
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::ZERO,
    );
    entity_inside(&mut world, button, arrow);
    assert!(get_bool(world.state(button), "powered"));
    assert!(has_neighbor_signal(&world, p(0, 63, 1)));
    let heard = sounds(&world);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].name, "minecraft:block.wooden_button.click_on");
    assert_eq!(heard[0].except, None);
    // Held through two re-checks.
    world.step(60);
    assert!(get_bool(world.state(button), "powered"));
    remove_entity(&mut world, arrow, RemovalReason::Discarded);
    world.step(30);
    assert!(!get_bool(world.state(button), "powered"));
    assert_eq!(
        sound_names(&world),
        [
            "minecraft:block.wooden_button.click_on",
            "minecraft:block.wooden_button.click_off"
        ]
    );
    let inside = Vec3::new(0.5, 64.0, 0.5);
    let snowball = projectile(&mut world, "minecraft:snowball", inside, Vec3::ZERO);
    entity_inside(&mut world, button, snowball);
    assert!(!get_bool(world.state(button), "powered"));
    remove_entity(&mut world, snowball, RemovalReason::Discarded);
    let trident = projectile(&mut world, "minecraft:trident", inside, Vec3::ZERO);
    entity_inside(&mut world, button, trident);
    assert!(get_bool(world.state(button), "powered"));
}

/// B39: stone buttons ignore arrows: an arrow inside does not press one, and a pressed stone
/// button with an arrow in it is released after its 20 ticks.
#[test]
fn stone_button_ignores_arrows() {
    let mut world = world();
    world.put(p(0, 63, 0), s("stone"));
    let button = p(0, 64, 0);
    world.put(button, sw("stone_button", &[("face", "floor")]));
    let arrow = projectile(
        &mut world,
        "minecraft:arrow",
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::ZERO,
    );
    entity_inside(&mut world, button, arrow);
    assert!(!get_bool(world.state(button), "powered"));
    assert!(sounds(&world).is_empty());
    let state = world.state(button);
    crate::redstone::button::press(&mut world, state, button, None);
    world.step(19);
    assert!(get_bool(world.state(button), "powered"));
    world.step(1);
    assert!(!get_bool(world.state(button), "powered"));
}

// =============================================================================================
// Facts
// =============================================================================================

/// B38: the facts of a projectile record: type, owner resolved by UUID, burning (fire ticks),
/// speed, the arrow flag, `may_interact` and `may_break`; `None` for another id.
#[test]
fn facts_from_record() {
    let mut world = world();
    world.add_player(PlayerFacts::standing(500, Vec3::new(0.5, 64.0, 5.5)));
    let players = world.memory_players().clone();
    let pos = p(0, 64, 0);
    let survival = GameMode::Survival;
    let arrow = projectile(
        &mut world,
        "minecraft:arrow",
        Vec3::new(0.5, 66.0, 0.5),
        Vec3::new(0.0, -0.6, 0.8),
    );
    let read = facts(&world, &players, arrow, pos, None, survival).unwrap();
    assert_eq!(read.owner, None);
    assert!(!read.owner_is_player && !read.burning && read.is_arrow);
    assert!((read.speed - 1.0).abs() < 1e-12);
    set_owner(&mut world, arrow, 500);
    set_fire(&mut world, arrow, 5);
    let read = facts(&world, &players, arrow, pos, None, survival).unwrap();
    assert_eq!(read.owner, Some(EntityRef::Player(500)));
    assert!(read.owner_is_player && read.burning && read.may_interact && read.may_break);
    let snowball = projectile(&mut world, "minecraft:snowball", Vec3::ZERO, Vec3::ZERO);
    let read = facts(&world, &players, snowball, pos, None, survival).unwrap();
    assert!(!read.is_arrow);
    assert!(facts(&world, &players, 12345, pos, None, survival).is_none());
}

/// Gates audit: the trident rule belongs to every speleothem, so 26.4's icicle breaks under a
/// fast trident too (`SpeleothemBlock.onProjectileHit`).
#[test]
fn gates_a_fast_trident_breaks_an_icicle() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut world = world();
        let pos = p(0, 64, 0);
        world.put(p(0, 65, 0), s("packed_ice"));
        world.put(
            pos,
            sw(
                "icicle",
                &[("vertical_direction", "down"), ("thickness", "tip")],
            ),
        );
        let trident = ProjectileFacts {
            type_id: types::type_id("minecraft:trident").unwrap(),
            speed: 2.0,
            ..plain(true)
        };
        react(&mut world, &centre_hit(pos, Direction::Down), &trident);
        assert_eq!(world.state(pos), 0, "the icicle broke");
    });
}
