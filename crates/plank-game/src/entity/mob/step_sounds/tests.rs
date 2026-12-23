use plank_types::{BlockPos, Vec3};

use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::mob::species::Species;
use crate::entity::physics::movement::{MoveFacts, MoveState, MoverType, move_with};
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::game_event::{DeliveryMode, GameEvent, ListenerEntry};
use crate::world::memory::MemoryWorld;

fn st(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn sound(name: &str) -> u32 {
    crate::entity::mob::sounds::sound_id(name).unwrap_or_else(|| panic!("no sound {name}"))
}

/// A world with a listener and a layer of `block` at `y` around the origin.
fn floor(block: &str) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.context().game_events.register(ListenerEntry::entity(
        "minecraft:overworld",
        EntityRef::Stored(999),
        Vec3::new(0.5, 0.5, 0.5),
        64,
        DeliveryMode::Unspecified,
    ));
    layer(&mut world, -1, block);
    world
}

fn layer(world: &mut MemoryWorld, y: i32, block: &str) {
    for x in -4..=8 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, y, z), st(block));
        }
    }
}

fn entity_mut(world: &mut MemoryWorld, id: i32) -> &mut Entity {
    world.context().entities.get_mut(id).unwrap()
}

fn add(world: &mut MemoryWorld, type_name: &str, y: f64) -> i32 {
    world.add_mob(type_name, Vec3::new(0.5, y, 0.5))
}

/// A move state one short move before the next step.
fn due() -> MoveState {
    MoveState {
        move_dist: 5.0,
        next_step: 5.0,
        ..MoveState::default()
    }
}

/// The sounds queued since the last call, as (event, volume, pitch).
fn take_sounds(world: &mut MemoryWorld) -> Vec<(u32, f32, f32)> {
    world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter_map(|event| match event {
            EntityEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } => Some((sound, volume, pitch)),
            _ => None,
        })
        .collect()
}

fn go(world: &mut MemoryWorld, id: i32, state: &mut MoveState, delta: Vec3) {
    let facts = MoveFacts::of(world.context_ref().entities.get(id).unwrap());
    move_with(world, id, state, &facts, MoverType::SelfMove, delta);
}

/// One move on the floor that passes the next step.
fn walk(world: &mut MemoryWorld, id: i32, state: &mut MoveState) -> Vec<(u32, f32, f32)> {
    take_sounds(world);
    go(world, id, state, Vec3::new(0.5, -0.01, 0.0));
    take_sounds(world)
}

/// The `step` and `swim` events posted, in order (a landing posts its own besides).
fn events(world: &MemoryWorld) -> Vec<GameEvent> {
    world
        .game_events()
        .iter()
        .map(|post| post.event)
        .filter(|event| matches!(*event, GameEvent::STEP | GameEvent::SWIM))
        .collect()
}

/// One step of a fresh mob of `type_name` on `block`.
fn step_of(type_name: &str, block: &str) -> Vec<(u32, f32, f32)> {
    let mut world = floor(block);
    let id = add(&mut world, type_name, 0.0);
    walk(&mut world, id, &mut due())
}

fn block_step(block: &str) -> (u32, f32, f32) {
    let sound_type = plank_data::physics::state(st(block)).unwrap().sound_type();
    (
        sound_type.step_event().unwrap(),
        sound_type.volume * 0.15,
        sound_type.pitch,
    )
}

#[test]
fn species_without_their_own_step_play_the_block_step() {
    for name in [
        "villager", "creeper", "cat", "enderman", "slime", "pillager",
    ] {
        let name = format!("minecraft:{name}");
        assert_eq!(
            step_of(&name, "minecraft:stone"),
            [block_step("minecraft:stone")],
            "{name}"
        );
    }
}

#[test]
fn species_with_their_own_step_sound() {
    let cases: &[(&str, &str, f32)] = &[
        ("cow", "entity.cow.step", 0.15),
        ("mooshroom", "entity.cow.step", 0.15),
        ("pig", "entity.pig.step", 0.15),
        ("chicken", "entity.chicken.step", 0.15),
        ("wolf", "entity.wolf.step", 0.15),
        ("sheep", "entity.sheep.step", 0.15),
        ("goat", "entity.goat.step", 0.15),
        ("llama", "entity.llama.step", 0.15),
        ("trader_llama", "entity.llama.step", 0.15),
        ("polar_bear", "entity.polar_bear.step", 0.15),
        ("panda", "entity.panda.step", 0.15),
        ("parrot", "entity.parrot.step", 0.15),
        ("armadillo", "entity.armadillo.step", 0.15),
        ("sniffer", "entity.sniffer.step", 0.15),
        ("frog", "entity.frog.step", 0.15),
        ("ravager", "entity.ravager.step", 0.15),
        ("creaking", "entity.creaking.step", 0.15),
        ("hoglin", "entity.hoglin.step", 0.15),
        ("zoglin", "entity.zoglin.step", 0.15),
        ("piglin", "entity.piglin.step", 0.15),
        ("piglin_brute", "entity.piglin_brute.step", 0.15),
        ("spider", "entity.spider.step", 0.15),
        ("cave_spider", "entity.spider.step", 0.15),
        ("zombie", "entity.zombie.step", 0.15),
        ("zombified_piglin", "entity.zombie.step", 0.15),
        ("husk", "entity.husk.step", 0.15),
        ("drowned", "entity.drowned.step", 0.15),
        ("zombie_villager", "entity.zombie_villager.step", 0.15),
        ("skeleton", "entity.skeleton.step", 0.15),
        ("stray", "entity.stray.step", 0.15),
        ("bogged", "entity.bogged.step", 0.15),
        ("parched", "entity.parched.step", 0.15),
        ("wither_skeleton", "entity.wither_skeleton.step", 0.15),
        ("turtle", "entity.turtle.shamble", 0.15),
        ("iron_golem", "entity.iron_golem.step", 1.0),
        ("copper_golem", "entity.copper_golem.step", 1.0),
        ("strider", "entity.strider.step", 1.0),
        ("warden", "entity.warden.step", 10.0),
        ("camel", "entity.camel.step", 1.0),
        ("camel_husk", "entity.camel_husk.step", 0.4),
    ];
    for &(name, step, volume) in cases {
        assert_eq!(
            step_of(&format!("minecraft:{name}"), "minecraft:stone"),
            [(sound(&format!("minecraft:{step}")), volume, 1.0)],
            "{name}"
        );
    }
}

#[test]
fn camels_on_sand_play_the_sand_step() {
    assert_eq!(
        step_of("minecraft:camel", "minecraft:sand"),
        [(sound("minecraft:entity.camel.step_sand"), 1.0, 1.0)]
    );
    assert_eq!(
        step_of("minecraft:camel_husk", "minecraft:red_concrete_powder"),
        [(sound("minecraft:entity.camel_husk.step_sand"), 0.4, 1.0)]
    );
}

#[test]
fn babies_play_their_own_step() {
    for (name, step) in [
        ("turtle", "entity.turtle.shamble_baby"),
        ("pig", "entity.baby_pig.step"),
        ("chicken", "entity.baby_chicken.step"),
    ] {
        let mut world = floor("minecraft:stone");
        let id = add(&mut world, &format!("minecraft:{name}"), 0.0);
        let EntityKind::Mob(mob) = &mut entity_mut(&mut world, id).kind else {
            unreachable!()
        };
        mob.mob.ageable.as_mut().unwrap().age = -100;
        assert_eq!(
            walk(&mut world, id, &mut due()),
            [(sound(&format!("minecraft:{step}")), 0.15, 1.0)],
            "{name}"
        );
    }
}

/// Silent and events-only species make no sound, but their steps still count and post `step`.
#[test]
fn species_without_a_step_sound_still_post_the_step_event() {
    for name in [
        "allay",
        "bee",
        "happy_ghast",
        "nautilus",
        "zombie_nautilus",
        "cod",
        "salmon",
        "tropical_fish",
        "pufferfish",
        "tadpole",
        "bat",
        "squid",
        "glow_squid",
        "silverfish",
        "endermite",
        "guardian",
        "elder_guardian",
        "breeze",
    ] {
        let mut world = floor("minecraft:stone");
        let id = add(&mut world, &format!("minecraft:{name}"), 0.0);
        let mut state = due();
        assert_eq!(walk(&mut world, id, &mut state), [], "{name}");
        assert_eq!(events(&world), [GameEvent::STEP], "{name}");
        assert_eq!(state.next_step, 6.0, "{name}");
    }
}

#[test]
fn a_silent_entity_and_a_passenger_make_no_step_sound() {
    let mut world = floor("minecraft:stone");
    let id = add(&mut world, "minecraft:villager", 0.0);
    entity_mut(&mut world, id).base.silent = true;
    assert_eq!(walk(&mut world, id, &mut due()), []);
    assert_eq!(events(&world), [GameEvent::STEP]);

    let mut world = floor("minecraft:stone");
    let id = add(&mut world, "minecraft:zombie", 0.0);
    entity_mut(&mut world, id).base.vehicle = Some(999);
    assert_eq!(walk(&mut world, id, &mut due()), []);
    assert_eq!(events(&world), []);
}

#[test]
fn a_mob_on_a_carpet_plays_the_block_under_it() {
    for block in ["minecraft:stone", "minecraft:white_wool"] {
        let mut world = floor(block);
        layer(&mut world, 0, "minecraft:red_carpet");
        let id = add(&mut world, "minecraft:villager", 0.0625);
        assert_eq!(
            walk(&mut world, id, &mut due()),
            [block_step(block)],
            "{block}"
        );
    }
}

/// The turtle, the strider and the warden step on their own cadence.
#[test]
fn species_cadence() {
    for (name, stride) in [("turtle", 0.15_f32), ("strider", 0.6), ("warden", 0.55)] {
        let mut world = floor("minecraft:stone");
        let id = add(&mut world, &format!("minecraft:{name}"), 0.0);
        let mut state = due();
        walk(&mut world, id, &mut state);
        assert_eq!(state.next_step, state.move_dist + stride, "{name}");
    }
}

#[test]
fn a_sulfur_cube_is_silent_only_while_it_holds_a_body() {
    for has_body in [false, true] {
        let mut world = floor("minecraft:stone");
        let id = add(&mut world, "minecraft:sulfur_cube", 0.0);
        let EntityKind::Mob(mob) = &mut entity_mut(&mut world, id).kind else {
            unreachable!()
        };
        let Species::SulfurCube(data) = &mut mob.species else {
            unreachable!()
        };
        data.has_body = has_body;
        let expected = if has_body {
            vec![]
        } else {
            vec![block_step("minecraft:stone")]
        };
        assert_eq!(walk(&mut world, id, &mut due()), expected, "{has_body}");
    }
}

/// A step on a crystal sound block chimes at most once per 20 ticks, louder each time, and
/// draws one float of the entity random for the pitch.
#[test]
fn amethyst_steps_chime() {
    for name in ["minecraft:villager", "minecraft:bee"] {
        let mut world = floor("minecraft:amethyst_block");
        let id = add(&mut world, name, 0.0);
        world.context().entity_random = JavaRandom::new(42);
        let mut reference = JavaRandom::new(42);
        let chime = sound("minecraft:block.amethyst_block.chime");
        let mut state = due();
        let step: Vec<_> = if name == "minecraft:bee" {
            vec![]
        } else {
            vec![block_step("minecraft:amethyst_block")]
        };
        let mut intensity = 0.07_f32;
        for tick in [20, 39, 40] {
            entity_mut(&mut world, id).base.tick_count = tick;
            state.next_step = state.move_dist;
            let mut expected = step.clone();
            if tick != 39 {
                if tick == 40 {
                    #[allow(clippy::cast_possible_truncation, reason = "vanilla's cast")]
                    let decay = 0.997_f64.powf(20.0) as f32;
                    intensity = intensity * decay + 0.07;
                }
                let pitch = 0.5 + intensity * reference.next_float() * 1.2;
                expected.push((chime, 0.1 + intensity * 1.2, pitch));
            }
            assert_eq!(walk(&mut world, id, &mut state), expected, "{name} {tick}");
        }
    }
}

/// A world flooded above a stone floor, the entity random seeded with 42.
fn pool() -> MemoryWorld {
    let mut world = floor("minecraft:stone");
    for y in 0..=3 {
        layer(&mut world, y, "minecraft:water");
    }
    world.context().entity_random = JavaRandom::new(42);
    world
}

const MOTION: Vec3 = Vec3::new(0.3, -0.1, 0.2);

/// `min(1, sqrt(0.2 x² + y² + 0.2 z²) × 0.35)` of [`MOTION`].
fn swim_volume() -> f32 {
    let fifth = f64::from(0.2_f32);
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's cast")]
    let length = (MOTION.x * MOTION.x * fifth + MOTION.y * MOTION.y + MOTION.z * MOTION.z * fifth)
        .sqrt() as f32;
    length * 0.35
}

/// One swim stroke of a mob floating in the pool: the sounds and the random it left behind.
fn swim_of(type_name: &str, silent: bool) -> (Vec<(u32, f32, f32)>, i64) {
    let mut world = pool();
    let id = add(&mut world, type_name, 1.5);
    let base = &mut entity_mut(&mut world, id).base;
    base.motion = MOTION;
    base.silent = silent;
    world.context().entity_random = JavaRandom::new(42);
    let mut state = MoveState {
        in_water: true,
        ..due()
    };
    take_sounds(&mut world);
    go(&mut world, id, &mut state, Vec3::new(0.5, 0.0, 0.0));
    let sounds = take_sounds(&mut world);
    (sounds, world.context().entity_random.next_long())
}

/// The pitch of the next swim sound of a random seeded with 42, and what it draws next.
fn swim_draws() -> (f32, i64) {
    let mut reference = JavaRandom::new(42);
    let pitch = 1.0 + (reference.next_float() - reference.next_float()) * 0.4;
    (pitch, reference.next_long())
}

#[test]
fn swimming_mobs_play_their_swim_sound() {
    let (pitch, after) = swim_draws();
    for (name, swim, factor) in [
        ("zombie", "entity.hostile.swim", 1.0_f32),
        ("hoglin", "entity.hostile.swim", 1.0),
        ("drowned", "entity.drowned.swim", 1.0),
        ("cod", "entity.fish.swim", 1.0),
        ("tadpole", "entity.fish.swim", 1.0),
        ("dolphin", "entity.dolphin.swim", 1.0),
        ("axolotl", "entity.axolotl.swim", 1.0),
        ("turtle", "entity.turtle.swim", 1.5),
        ("nautilus", "entity.nautilus.swim", 1.0),
        ("zombie_nautilus", "entity.zombie_nautilus.swim", 1.0),
        ("pig", "entity.generic.swim", 1.0),
        ("slime", "entity.generic.swim", 1.0),
    ] {
        let expected = (
            sound(&format!("minecraft:{swim}")),
            swim_volume() * factor,
            pitch,
        );
        assert_eq!(
            swim_of(&format!("minecraft:{name}"), false),
            (vec![expected], after),
            "{name}"
        );
    }
    // A skeleton horse off the ground: the swim sound, up to 0.1 loud.
    assert_eq!(
        swim_of("minecraft:skeleton_horse", false),
        (
            vec![(sound("minecraft:entity.skeleton_horse.swim"), 0.1, pitch)],
            after
        )
    );
}

#[test]
fn a_silent_swimmer_still_draws_and_an_events_only_one_does_not() {
    assert_eq!(swim_of("minecraft:zombie", true), (vec![], swim_draws().1));
    let untouched = JavaRandom::new(42).next_long();
    assert_eq!(swim_of("minecraft:guardian", false), (vec![], untouched));
}

/// A drowned with the swimming flag makes no step on the bottom: it swims.
#[test]
fn a_swimming_drowned_makes_no_step() {
    let mut world = pool();
    let id = add(&mut world, "minecraft:drowned", 0.0);
    let entity = entity_mut(&mut world, id);
    let slot = index(entity.base.type_id, "DATA_SHARED_FLAGS_ID").unwrap();
    entity.base.data.set(slot, DataValue::Byte(0x10));
    let mut state = MoveState {
        in_water: true,
        ..due()
    };
    let sounds: Vec<u32> = walk(&mut world, id, &mut state)
        .into_iter()
        .map(|(event, ..)| event)
        .collect();
    assert_eq!(sounds, [sound("minecraft:entity.drowned.swim")]);
    assert_eq!(events(&world), [GameEvent::SWIM]);
}

/// The swim sound of a mount a player steers is as loud as the rider's fall of one tick of
/// gravity.
#[test]
fn a_player_steered_mount_swims_with_the_riders_fall() {
    use plank_items::components::equippable::EquipmentSlot;

    let mut world = pool();
    let id = add(&mut world, "minecraft:horse", 1.5);
    let rider = 50;
    let mut facts = crate::world::PlayerFacts::standing(rider, Vec3::new(0.5, 3.0, 0.5));
    facts.vehicle = Some(id);
    world.add_player(facts);
    {
        let entity = entity_mut(&mut world, id);
        entity.base.motion = MOTION;
        entity.base.passenger_ids.push(rider);
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a horse");
        };
        let saddle = plank_items::ItemId::from_name("minecraft:saddle").unwrap();
        mob.mob
            .equipment
            .set(EquipmentSlot::Saddle, plank_items::ItemStack::of(saddle, 1));
    }
    take_sounds(&mut world);
    super::play_swim_sound(&mut world, id);
    let sounds = take_sounds(&mut world);
    let [(_, volume, _)] = sounds.as_slice() else {
        panic!("{sounds:?}");
    };
    assert!((volume - 0.078_4 * 0.4).abs() < 1e-5, "{volume}");
}
