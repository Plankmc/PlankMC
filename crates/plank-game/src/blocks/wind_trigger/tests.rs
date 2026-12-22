//! The TRIGGER block reactions (M10b design B28; X1 S7) on [`MemoryWorld`]: a wind charge's
//! burst beside each block, as X1 S7's lanes.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state::get_bool;
use crate::entity::EntityRef;
use crate::redstone::interact::testing::{Heard, p, s, set, sound_names, sounds, sw};
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::explosion::{ExplosionParams, explode};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::memory::MemoryWorld;

/// A world with a stone floor at y −1 around the origin.
fn floor() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -3..=3 {
        for z in -3..=3 {
            world.put(p(x, -1, z), s("stone"));
        }
    }
    world
}

/// A wind charge's burst at `(0.5, y, 0.5)`; the outbox is cleared first.
fn burst(world: &mut MemoryWorld, y: f64) {
    burst_at(world, Vec3::new(0.5, y, 0.5));
}

/// A wind charge's burst at `at`; the outbox is cleared first.
fn burst_at(world: &mut MemoryWorld, at: Vec3) {
    world.context().events.drain();
    explode(world, ExplosionParams::wind_charge(at, None));
}

/// The only sound heard: its name, for everyone, volume 1, pitch in `[0.9, 1.0)`.
fn toggle_heard(world: &MemoryWorld) -> String {
    let heard: Vec<Heard> = sounds(world);
    assert_eq!(heard.len(), 1, "{heard:?}");
    let sound = &heard[0];
    assert_eq!(sound.source, SoundSource::Blocks);
    assert_eq!((sound.volume, sound.except), (1.0, None));
    assert!((0.9..1.0).contains(&sound.pitch), "{}", sound.pitch);
    sound.name.clone()
}

fn door(world: &mut MemoryWorld, name: &str, lower: BlockPos) {
    let upper = BlockPos::new(lower.x, lower.y + 1, lower.z);
    world.put(lower, sw(name, &[("half", "lower"), ("facing", "north")]));
    world.put(upper, sw(name, &[("half", "upper"), ("facing", "north")]));
}

fn open(world: &MemoryWorld, pos: BlockPos) -> bool {
    get_bool(world.state(pos), "open")
}

fn states(world: &MemoryWorld, positions: &[BlockPos]) -> Vec<u16> {
    positions.iter().map(|&pos| world.state(pos)).collect()
}

#[test]
fn trigger_toggles_wooden_doors_trapdoors_gates() {
    // An oak door: both halves open with the open sound, a second burst closes them.
    let mut world = floor();
    door(&mut world, "oak_door", p(0, 0, 0));
    burst(&mut world, 1.0);
    assert!(open(&world, p(0, 0, 0)) && open(&world, p(0, 1, 0)));
    assert_eq!(toggle_heard(&world), "minecraft:block.wooden_door.open");
    burst(&mut world, 1.0);
    assert!(!open(&world, p(0, 0, 0)) && !open(&world, p(0, 1, 0)));
    assert_eq!(toggle_heard(&world), "minecraft:block.wooden_door.close");
    // Copper doors open by wind too (`BlockSetType.COPPER`).
    let mut world = floor();
    door(&mut world, "copper_door", p(0, 0, 0));
    burst(&mut world, 1.0);
    assert!(open(&world, p(0, 0, 0)) && open(&world, p(0, 1, 0)));
    assert_eq!(toggle_heard(&world), "minecraft:block.copper_door.open");
    // A powered door stays as it is.
    let mut world = floor();
    door(&mut world, "oak_door", p(0, 0, 0));
    world.put(
        p(0, 0, 0),
        sw(
            "oak_door",
            &[("half", "lower"), ("facing", "north"), ("powered", "true")],
        ),
    );
    burst(&mut world, 1.0);
    assert!(!open(&world, p(0, 0, 0)));
    assert!(sounds(&world).is_empty());
    // An oak trapdoor.
    let mut world = floor();
    world.put(p(0, 0, 0), s("oak_trapdoor"));
    burst(&mut world, 1.25);
    assert!(open(&world, p(0, 0, 0)));
    assert_eq!(toggle_heard(&world), "minecraft:block.wooden_trapdoor.open");
    // A fence gate keeps its facing.
    let mut world = floor();
    let gate = sw("oak_fence_gate", &[("facing", "east")]);
    world.put(p(0, 0, 0), gate);
    burst(&mut world, 1.25);
    assert_eq!(
        world.state(p(0, 0, 0)),
        sw("oak_fence_gate", &[("facing", "east"), ("open", "true")])
    );
    assert_eq!(toggle_heard(&world), "minecraft:block.fence_gate.open");
    burst(&mut world, 1.25);
    assert_eq!(world.state(p(0, 0, 0)), gate);
    assert_eq!(toggle_heard(&world), "minecraft:block.fence_gate.close");
}

/// A wind charge record at the origin (`breeze`: a breeze's kind), added fresh.
fn charge(world: &mut MemoryWorld, breeze: bool) -> i32 {
    let name = if breeze {
        "minecraft:breeze_wind_charge"
    } else {
        "minecraft:wind_charge"
    };
    let entity = crate::interaction::shoot::fresh_projectile(world, name, Vec3::ZERO, 1).unwrap();
    crate::entity::add_fresh_entity(world, entity)
}

/// A wind charge's burst of `breeze`'s kind at `at` with the charge as its source.
fn burst_from(world: &mut MemoryWorld, at: Vec3, source: i32, breeze: bool) {
    world.context().events.drain();
    let source = Some(EntityRef::Stored(source));
    let params = if breeze {
        ExplosionParams::breeze_wind_charge(at, source)
    } else {
        ExplosionParams::wind_charge(at, source)
    };
    explode(world, params);
}

/// `ServerExplosion.canTriggerBlocks`: a breeze's wind burst reacts with blocks only while
/// `mob_griefing` is on; a player's wind charge reacts either way.
#[test]
fn breeze_burst_needs_mob_griefing() {
    let mut world = floor();
    door(&mut world, "oak_door", p(0, 0, 0));
    world.put(p(1, 0, 0), sw("stone_button", &[("face", "floor")]));
    world.context().rules.mob_griefing = false;
    let breeze = charge(&mut world, true);
    let at = Vec3::new(0.5, 1.0, 0.5);
    burst_from(&mut world, at, breeze, true);
    assert!(!open(&world, p(0, 0, 0)), "the door stays as it is");
    assert!(!get_bool(world.state(p(1, 0, 0)), "powered"));
    assert!(sounds(&world).is_empty());
    world.context().rules.mob_griefing = true;
    burst_from(&mut world, at, breeze, true);
    assert!(open(&world, p(0, 0, 0)), "the door opens with the rule on");
    assert!(get_bool(world.state(p(1, 0, 0)), "powered"));
    // A player's wind charge is not gated by the rule.
    let mut world = floor();
    door(&mut world, "oak_door", p(0, 0, 0));
    world.context().rules.mob_griefing = false;
    let player = charge(&mut world, false);
    burst_from(&mut world, at, player, false);
    assert!(open(&world, p(0, 0, 0)), "a player's charge opens it");
}

/// `DoorBlock.setOpen`, `TrapDoorBlock.playSound` and `FenceGateBlock.onExplosionHit` post
/// their `block_open`/`block_close` game event next to the wind toggle (a calibrated sensor
/// can hear frequency 10).
#[test]
fn trigger_posts_open_and_close_events() {
    fn posts(world: &mut MemoryWorld, event: GameEvent) -> Vec<(Vec3, GameEventContext)> {
        world
            .take_game_events()
            .into_iter()
            .filter(|post| post.event == event)
            .map(|post| (post.origin, post.context))
            .collect()
    }
    // A door: the lower half's position, no source, no affected state.
    let mut world = floor();
    world.listen(p(0, 0, 0), 16);
    door(&mut world, "oak_door", p(0, 0, 0));
    burst(&mut world, 1.0);
    assert_eq!(
        posts(&mut world, GameEvent::BLOCK_OPEN),
        vec![(block_center(p(0, 0, 0)), GameEventContext::default())]
    );
    burst(&mut world, 1.0);
    assert_eq!(
        posts(&mut world, GameEvent::BLOCK_CLOSE),
        vec![(block_center(p(0, 0, 0)), GameEventContext::default())]
    );
    // A trapdoor: its own position.
    let mut world = floor();
    world.listen(p(0, 0, 0), 16);
    world.put(p(0, 0, 0), s("oak_trapdoor"));
    burst(&mut world, 1.25);
    assert_eq!(
        posts(&mut world, GameEvent::BLOCK_OPEN),
        vec![(block_center(p(0, 0, 0)), GameEventContext::default())]
    );
    // A fence gate: the context carries the state before the toggle.
    let mut world = floor();
    world.listen(p(0, 0, 0), 16);
    let gate = sw("oak_fence_gate", &[("facing", "east")]);
    world.put(p(0, 0, 0), gate);
    burst(&mut world, 1.25);
    assert_eq!(
        posts(&mut world, GameEvent::BLOCK_OPEN),
        vec![(block_center(p(0, 0, 0)), GameEventContext::of_state(gate))]
    );
}

#[test]
fn trigger_presses_buttons_pulls_levers() {
    // X1 S7: both buttons pressed, released 20 (stone) and 30 (oak) ticks later.
    let mut world = floor();
    world.put(p(0, 0, 0), sw("stone_button", &[("face", "floor")]));
    world.put(p(1, 0, 0), sw("oak_button", &[("face", "floor")]));
    burst_at(&mut world, Vec3::new(1.0, 0.25, 0.5));
    let pressed = |world: &MemoryWorld| {
        [p(0, 0, 0), p(1, 0, 0)].map(|pos| get_bool(world.state(pos), "powered"))
    };
    assert_eq!(pressed(&world), [true, true]);
    let mut names = sound_names(&world);
    names.sort();
    assert_eq!(
        names,
        [
            "minecraft:block.stone_button.click_on",
            "minecraft:block.wooden_button.click_on"
        ]
    );
    // Everyone hears the presses (no presser).
    assert!(sounds(&world).iter().all(|heard| heard.except.is_none()));
    world.step(19);
    assert_eq!(pressed(&world), [true, true]);
    world.step(1);
    assert_eq!(pressed(&world), [false, true]);
    world.step(10);
    assert_eq!(pressed(&world), [false, false]);
    assert!(sound_names(&world).contains(&"minecraft:block.wooden_button.click_off".to_owned()));
    // A lever toggles each time.
    let mut world = floor();
    world.put(p(0, 0, 0), sw("lever", &[("face", "floor")]));
    burst(&mut world, 0.25);
    assert!(get_bool(world.state(p(0, 0, 0)), "powered"));
    assert_eq!(sound_names(&world), ["minecraft:block.lever.click"]);
    burst(&mut world, 0.25);
    assert!(!get_bool(world.state(p(0, 0, 0)), "powered"));
}

#[test]
fn trigger_rings_bells_volume_2() {
    let mut world = floor();
    let bell = p(0, 0, 0);
    set(
        &mut world,
        bell,
        sw("bell", &[("attachment", "floor"), ("facing", "west")]),
    );
    assert!(world.block_entity(bell).is_some());
    burst(&mut world, 1.25);
    assert_eq!(world.context_ref().block_events.records().len(), 1);
    let heard = sounds(&world);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0].name, "minecraft:block.bell.use");
    assert_eq!((heard[0].volume, heard[0].pitch), (2.0, 1.0));
    assert_eq!(heard[0].except, None);
}

#[test]
fn trigger_extinguishes_candles() {
    let mut world = floor();
    world.put(
        p(0, 0, 0),
        sw("candle", &[("lit", "true"), ("candles", "2")]),
    );
    world.put(p(1, 0, 0), sw("candle_cake", &[("lit", "true")]));
    world.put(p(-1, 0, 0), s("white_candle"));
    burst(&mut world, 0.25);
    assert_eq!(world.state(p(0, 0, 0)), sw("candle", &[("candles", "2")]));
    assert_eq!(world.state(p(1, 0, 0)), s("candle_cake"));
    // The unlit candle stays silent: two sounds.
    let heard = sounds(&world);
    assert_eq!(heard.len(), 2, "{heard:?}");
    for sound in heard {
        assert_eq!(sound.name, "minecraft:block.candle.extinguish");
        assert_eq!((sound.volume, sound.pitch, sound.except), (1.0, 1.0, None));
    }
}

/// A candle put out by a burst posts `block_change` without a source.
#[test]
fn trigger_posts_block_change_for_candles() {
    let mut world = floor();
    world.listen(p(0, 0, 0), 16);
    world.put(p(0, 0, 0), sw("candle", &[("lit", "true")]));
    world.put(p(1, 0, 0), sw("candle_cake", &[("lit", "true")]));
    world.put(p(-1, 0, 0), s("white_candle"));
    burst(&mut world, 0.25);
    let mut posts: Vec<(Vec3, GameEventContext)> = world
        .take_game_events()
        .into_iter()
        .filter(|post| post.event == GameEvent::BLOCK_CHANGE)
        .map(|post| (post.origin, post.context))
        .collect();
    posts.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));
    assert_eq!(
        posts,
        [p(0, 0, 0), p(1, 0, 0)].map(|pos| (block_center(pos), GameEventContext::default()))
    );
}

#[test]
fn trigger_skips_iron_doors_and_copper_bulbs() {
    let mut world = floor();
    door(&mut world, "iron_door", p(0, 0, 0));
    world.put(p(1, 0, 0), s("iron_trapdoor"));
    world.put(p(-1, 0, 0), s("copper_bulb"));
    world.put(p(0, 0, 1), s("stone"));
    let watched = [p(0, 0, 0), p(0, 1, 0), p(1, 0, 0), p(-1, 0, 0), p(0, 0, 1)];
    let before = states(&world, &watched);
    burst(&mut world, 1.0);
    assert_eq!(states(&world, &watched), before);
    assert!(sounds(&world).is_empty());
    // A pressed button is not pressed again.
    let mut world = floor();
    let pressed = sw("stone_button", &[("face", "floor"), ("powered", "true")]);
    world.put(p(0, 0, 0), pressed);
    burst(&mut world, 0.25);
    assert_eq!(world.state(p(0, 0, 0)), pressed);
    assert!(sounds(&world).is_empty());
}
