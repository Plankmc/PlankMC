//! Tests of the block contact pass (M10 design D11, D24; S5, S12).

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::events::EntityEvent;
use crate::entity::orb::ExperienceOrb;
use crate::entity::{Entity, EntityBase, EntityKind};
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;

fn st(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn with(name: &str, properties: &[(&str, &str)]) -> u16 {
    plank_data::blocks::block(name)
        .unwrap()
        .state_with(properties)
        .unwrap()
}

fn type_id(name: &str) -> i32 {
    i32::from(plank_data::entities::entity_type_id(name).unwrap())
}

fn sound(name: &str) -> u32 {
    crate::blocks::sign::sound_id(name).unwrap()
}

/// A survival player standing at `pos` (box 0.6 × 1.8), not burning (−20 fire ticks).
fn player_at(pos: Vec3) -> ContactBody {
    ContactBody {
        entity: EntityRef::Player(1),
        type_id: type_id("minecraft:player"),
        pos,
        old_pos: pos,
        width: 0.6,
        height: 1.8,
        eye_height: 1.62,
        living: true,
        remaining_fire_ticks: -PLAYER_FIRE_IMMUNE_TICKS,
        ..ContactBody::default()
    }
}

/// A host over a [`MemoryWorld`] recording each hurt with the body's fire ticks at that time.
struct Host {
    world: MemoryWorld,
    hurts: Vec<(String, f32, i32)>,
    accept: bool,
}

impl Host {
    fn new(world: MemoryWorld) -> Self {
        Self {
            world,
            hurts: Vec::new(),
            accept: true,
        }
    }

    fn kinds(&self) -> Vec<&str> {
        self.hurts.iter().map(|(k, _, _)| k.as_str()).collect()
    }

    fn sounds(&mut self) -> Vec<(u32, SoundSource, f32, f32)> {
        self.world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .filter_map(|event| match event {
                EntityEvent::Sound {
                    sound,
                    source,
                    volume,
                    pitch,
                    ..
                } => Some((sound, source, volume, pitch)),
                _ => None,
            })
            .collect()
    }
}

impl ContactHost for Host {
    fn world(&mut self) -> &mut dyn BlockWorld {
        &mut self.world
    }

    fn hurt(&mut self, body: &mut ContactBody, source: &DamageSource, amount: f32) -> bool {
        self.hurts
            .push((source.kind.clone(), amount, body.remaining_fire_ticks));
        self.accept
    }
}

/// The movement of an entity standing still at its position.
fn still(body: &ContactBody) -> [Movement; 1] {
    [Movement {
        from: body.pos,
        to: body.pos,
        delta: None,
    }]
}

/// One pass of `body` standing still.
fn tick(host: &mut Host, body: &mut ContactBody) {
    let movements = still(body);
    apply_effects_to_body(host, body, &movements, true);
}

/// A stored entity of type `minecraft:item` (an orb record: health 5) at `pos`.
fn spawn_item(world: &mut MemoryWorld, pos: Vec3) -> i32 {
    let id = world.context().entity_ids.next();
    let mut base = EntityBase::new(id, 0, type_id("minecraft:item"), pos, 0.25, 0.25);
    base.tick_count = 1;
    world.context().entities.add(Entity {
        base,
        kind: EntityKind::ExperienceOrb(ExperienceOrb::new(1)),
    });
    id
}

fn base(world: &MemoryWorld, id: i32) -> &EntityBase {
    &world.context_ref().entities.get(id).unwrap().base
}

fn health(world: &MemoryWorld, id: i32) -> Option<i16> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::ExperienceOrb(orb) => Some(orb.health),
        _ => None,
    }
}

#[test]
fn visit_cap_16_and_dedup() {
    // A short move visits the box's cells as step 0, X fastest, then Y, then Z.
    let mut seen = Vec::new();
    let area = [0.5, 0.5, 0.5, 1.5, 1.5, 0.9];
    for_each_block_intersected_between(Vec3::ZERO, Vec3::ZERO, &area, &mut |pos, step| {
        seen.push((pos, step));
        true
    });
    let cells: Vec<_> = seen.iter().map(|(p, s)| (p.x, p.y, p.z, *s)).collect();
    assert_eq!(
        cells,
        [(0, 0, 0, 0), (1, 0, 0, 0), (0, 1, 0, 0), (1, 1, 0, 0)]
    );

    // A 30-block fall through a column of cactus: one step per cell crossed, the start cell
    // with the first; the walk stops at step 16 (16 cells: y 30 down to 15), then the spent
    // budget adds the box at the end (y 0). A second movement over the end cell does not
    // visit it again (each block once per pass).
    let mut world = MemoryWorld::new();
    for y in 0..=31 {
        world.put(BlockPos::new(0, y, 0), st("minecraft:cactus"));
    }
    let mut host = Host::new(world);
    let mut body = ContactBody {
        entity: EntityRef::Player(1),
        width: 0.25,
        height: 0.25,
        pos: Vec3::new(0.5, 0.5, 0.5),
        ..ContactBody::default()
    };
    let fall = Movement {
        from: Vec3::new(0.5, 30.5, 0.5),
        to: Vec3::new(0.5, 0.5, 0.5),
        delta: None,
    };
    let rest = Movement {
        from: fall.to,
        to: fall.to,
        delta: None,
    };
    apply_effects_to_body(&mut host, &mut body, &[fall, rest], true);
    assert_eq!(host.hurts.len(), 17);
    assert!(host.kinds().iter().all(|k| *k == "minecraft:cactus"));

    // The walk's steps for that fall: cell y = 30 − k at step k (the start cell with step 1).
    let mut steps = Vec::new();
    let to = Vec3::new(0.5, 0.5, 0.5);
    let e = f64::from(1.0e-5_f32);
    let area = [
        0.375 + e,
        0.5 + e,
        0.375 + e,
        0.625 - e,
        0.75 - e,
        0.625 - e,
    ];
    for_each_block_intersected_between(Vec3::new(0.5, 30.5, 0.5), to, &area, &mut |pos, step| {
        steps.push((pos.y, step));
        true
    });
    assert_eq!(steps[0], (29, 1));
    assert_eq!(steps[1], (30, 1));
    assert_eq!(steps[2], (28, 2));
    assert_eq!(steps.last(), Some(&(0, 30)));
    assert_eq!(steps.len(), 31);
}

#[test]
fn effect_order_per_step() {
    let mut c = InsideEffectCollector::new();
    let pos = BlockPos::new(1, 2, 3);
    c.advance_step(0);
    c.apply(InsideEffect::Extinguish);
    c.run_after(
        InsideEffect::FireIgnite,
        ContactAction::Hurt {
            kind: "minecraft:in_fire",
            amount: 1.0,
        },
    );
    c.apply(InsideEffect::FireIgnite);
    c.apply(InsideEffect::FireIgnite);
    c.run_before(InsideEffect::Extinguish, ContactAction::LowerCauldron(pos));
    c.apply(InsideEffect::Freeze);
    // The same step again: nothing flushes yet.
    c.advance_step(0);
    c.advance_step(1);
    c.apply(InsideEffect::LavaIgnite);
    c.run_after(InsideEffect::LavaIgnite, ContactAction::LavaHurt);
    c.apply(InsideEffect::ClearFreeze);
    c.flush_step();
    let hurt = ContactAction::Hurt {
        kind: "minecraft:in_fire",
        amount: 1.0,
    };
    assert_eq!(
        c.take_flushed(),
        [
            ContactAction::Effect(InsideEffect::Freeze),
            ContactAction::Effect(InsideEffect::FireIgnite),
            hurt,
            ContactAction::LowerCauldron(pos),
            ContactAction::Effect(InsideEffect::Extinguish),
            ContactAction::Effect(InsideEffect::ClearFreeze),
            ContactAction::Effect(InsideEffect::LavaIgnite),
            ContactAction::LavaHurt,
        ]
    );
    // Through the pass: lava (step 0, its own cell) before water (step 1) on a long move, so
    // the lava's ignite and hurt run before the water's extinguish.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:water"));
    world.put(BlockPos::new(0, 3, 0), st("minecraft:lava"));
    let mut host = Host::new(world);
    let mut body = ContactBody {
        entity: EntityRef::Player(1),
        width: 0.25,
        height: 0.25,
        living: true,
        remaining_fire_ticks: -20,
        pos: Vec3::new(0.5, 0.1, 0.5),
        ..ContactBody::default()
    };
    let fall = Movement {
        from: Vec3::new(0.5, 3.1, 0.5),
        to: body.pos,
        delta: None,
    };
    apply_effects_to_body(&mut host, &mut body, &[fall], true);
    // Lava ignited (300) and hurt; the water then extinguished.
    assert_eq!(host.hurts, [("minecraft:lava".to_owned(), 4.0, 300)]);
    assert_eq!(body.remaining_fire_ticks, 0);
}

#[test]
fn cauldron_lowers_before_extinguish() {
    let cauldron = |name: &str, level: i32| with(name, &[("level", &level.to_string())]);
    for (block, level, burning, expected) in [
        (
            "minecraft:water_cauldron",
            3,
            true,
            Some(("minecraft:water_cauldron", 2)),
        ),
        ("minecraft:water_cauldron", 1, true, None),
        (
            "minecraft:powder_snow_cauldron",
            2,
            true,
            Some(("minecraft:water_cauldron", 1)),
        ),
        (
            "minecraft:water_cauldron",
            3,
            false,
            Some(("minecraft:water_cauldron", 3)),
        ),
    ] {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 0, 0);
        world.put(pos, cauldron(block, level));
        let mut host = Host::new(world);
        let mut body = player_at(Vec3::new(0.5, 0.3, 0.5));
        if burning {
            body.remaining_fire_ticks = 100;
        }
        tick(&mut host, &mut body);
        let state = host.world.state(pos);
        match expected {
            Some((name, level)) => assert_eq!(state, cauldron(name, level), "{block} {level}"),
            None => assert_eq!(state, st("minecraft:cauldron")),
        }
        // The extinguish ran after the lowering (which needed the fire): out, grace −20.
        assert_eq!(body.remaining_fire_ticks, -20);
        let sounds = host.sounds();
        if burning {
            assert_eq!(sounds.len(), 1);
            assert_eq!(sounds[0].0, sound(EXTINGUISH_SOUND));
            assert_eq!(sounds[0].1, SoundSource::Players);
        } else {
            assert!(sounds.is_empty());
        }
    }
    // Above the content (feet over the water's top in a level 1 cauldron): no contact.
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 0, 0),
        cauldron("minecraft:water_cauldron", 1),
    );
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 1.0 - 1.0 / 16.0, 0.5));
    body.remaining_fire_ticks = 100;
    body.height = 0.1;
    tick(&mut host, &mut body);
    assert_eq!(body.remaining_fire_ticks, 100);
}

#[test]
fn fire_grace_negative_ticks() {
    // A non-living entity has no grace (0 fire ticks): it ignites for 8 s at once, then
    // `in_fire`.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:fire"));
    let id = spawn_item(&mut world, Vec3::new(0.5, 0.0, 0.5));
    apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[]);
    // No pairs: no movement replayed, nothing happens.
    assert_eq!(base(&world, id).remaining_fire_ticks, 0);
    let pos = base(&world, id).pos;
    apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
    assert_eq!(base(&world, id).remaining_fire_ticks, 160);
    assert_eq!(health(&world, id), Some(4));

    // A player: −20 counts up by one per contact tick; `in_fire` hurts every tick (the
    // pipeline's cooldown decides); ignition on the 20th tick.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:fire"));
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    for t in 1..=19 {
        tick(&mut host, &mut body);
        assert_eq!(body.remaining_fire_ticks, -20 + t);
    }
    tick(&mut host, &mut body);
    assert_eq!(body.remaining_fire_ticks, 160);
    assert_eq!(host.hurts.len(), 20);
    assert!(
        host.hurts
            .iter()
            .all(|(k, a, _)| k == "minecraft:in_fire" && *a == 1.0)
    );
    // The hurt runs after the ignite of its step.
    assert_eq!(host.hurts[19].2, 160);

    // Leaving after 5 ticks (not burning yet): the grace restarts at −20.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:fire"));
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    for _ in 0..5 {
        tick(&mut host, &mut body);
    }
    assert_eq!(body.remaining_fire_ticks, -15);
    body.pos = Vec3::new(3.5, 0.0, 0.5);
    tick(&mut host, &mut body);
    assert_eq!(body.remaining_fire_ticks, -20);
    // Soul fire hurts 2.0; a fire-immune entity is never ignited.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:soul_fire"));
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.fire_immune = true;
    tick(&mut host, &mut body);
    assert_eq!(host.hurts, [("minecraft:in_fire".to_owned(), 2.0, -20)]);
    assert_eq!(body.remaining_fire_ticks, -20);
}

#[test]
fn player_fire_ignition_level_random() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:fire"));
    world.context().random = LegacyRandom::new(7);
    world.context().entity_random = JavaRandom::new(7);
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.remaining_fire_ticks = 0;
    let mut expected = LegacyRandom::new(7);
    let mut fire = 160;
    // At 0: + nextInt(1, 3) then ignite to 160; afterwards each tick adds nextInt(1, 3).
    let first = 1 + expected.next_int_bounded(2);
    tick(&mut host, &mut body);
    assert!((1..=2).contains(&first));
    assert_eq!(body.remaining_fire_ticks, fire);
    for _ in 0..5 {
        fire += 1 + expected.next_int_bounded(2);
        tick(&mut host, &mut body);
        assert_eq!(body.remaining_fire_ticks, fire);
    }
    // The entity random is untouched (no sound while burning).
    let mut untouched = JavaRandom::new(7);
    assert_eq!(
        host.world.context().entity_random.next_long(),
        untouched.next_long()
    );
    // A non-living entity at 0 or more gains nothing.
    let mut item = ContactBody {
        remaining_fire_ticks: 50,
        ..ContactBody::default()
    };
    let before = host.world.context_ref().random.clone();
    fire_ignite(&mut host.world, &mut item);
    assert_eq!(item.remaining_fire_ticks, 160);
    assert_eq!(host.world.context_ref().random, before);
}

#[test]
fn lava_ignite_then_damage() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:lava"));
    world.context().entity_random = JavaRandom::new(3);
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.ticks_frozen = 40;
    tick(&mut host, &mut body);
    // Freezing cleared, ignited for 15 s, then the hurt (which sees the fire).
    assert_eq!(host.hurts, [("minecraft:lava".to_owned(), 4.0, 300)]);
    assert_eq!(body.remaining_fire_ticks, 300);
    assert_eq!(body.ticks_frozen, 0);
    // The burn sound on success (0.4, 2 + 0.4 × nextFloat), then the extinguish sound for
    // the freezing that ended.
    let mut random = JavaRandom::new(3);
    let burn = 2.0 + random.next_float() * 0.4;
    let sounds = host.sounds();
    assert_eq!(
        sounds[0],
        (sound(BURN_SOUND), SoundSource::Players, 0.4, burn)
    );
    assert_eq!(sounds[1].0, sound(EXTINGUISH_SOUND));
    // A refused hurt (the cooldown) plays no sound.
    host.accept = false;
    tick(&mut host, &mut body);
    assert!(host.sounds().is_empty());
    // An item burns to death in 2 ticks; the sound only on the killing tick (S5).
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:lava"));
    let id = spawn_item(&mut world, Vec3::new(0.5, 0.2, 0.5));
    let at = |world: &MemoryWorld| base(world, id).pos;
    let pos = at(&world);
    apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
    assert_eq!(health(&world, id), Some(1));
    assert_eq!(base(&world, id).remaining_fire_ticks, 300);
    assert!(world.context().events.entities.take().is_empty());
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 2;
    apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
    assert!(world.context_ref().entities.get(id).is_none());
    let events = world.context().events.entities.take();
    assert!(
        events.iter().any(|e| matches!(e, EntityEvent::Sound { sound: s, source: SoundSource::Ambient, .. } if *s == sound(BURN_SOUND))),
        "{events:?}"
    );
}

#[test]
fn cactus_hits_before_collector() {
    // Fire first in visit order (x = 0), cactus second (x = 1): the cactus hurts at once,
    // the fire's hurt waits for the flush.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:fire"));
    world.put(BlockPos::new(1, 0, 0), st("minecraft:cactus"));
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(1.0, 0.0, 0.5));
    tick(&mut host, &mut body);
    assert_eq!(host.kinds(), ["minecraft:cactus", "minecraft:in_fire"]);
    // The cactus hit came before the ignite step (the grace still at −20).
    assert_eq!(host.hurts[0].2, -20);
    // Standing still 0.05 inside the cactus cell, outside its collision box: hurt (S12).
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:cactus"));
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(1.25, 0.0, 0.5));
    tick(&mut host, &mut body);
    assert_eq!(host.kinds(), ["minecraft:cactus"]);
    // An item standing against it dies in 5 hits (S5).
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:cactus"));
    let id = spawn_item(&mut world, Vec3::new(1.1, 0.0, 0.5));
    let pos = base(&world, id).pos;
    for hit in 1..=5 {
        apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
        assert_eq!(world.context_ref().entities.get(id).is_none(), hit == 5);
    }
}

#[test]
fn rain_clears_fire() {
    // Plains, raining, open sky: a player in fire takes `in_fire` but never burns, and no
    // extinguish sound plays (S12).
    let mut world = MemoryWorld::new();
    let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|biomes| biomes.id_of("minecraft:plains"))
        .unwrap();
    world.fill_biome(plains);
    world.put(BlockPos::new(8, 63, 8), st("minecraft:grass_block"));
    world.put(BlockPos::new(8, 64, 8), st("minecraft:fire"));
    world.put(BlockPos::new(10, 63, 8), st("minecraft:grass_block"));
    world.context().environment.raining = true;
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(8.5, 64.0, 8.5));
    body.remaining_fire_ticks = -1;
    for _ in 0..30 {
        tick(&mut host, &mut body);
        assert!(!body.is_on_fire());
    }
    assert_eq!(host.hurts.len(), 30);
    assert!(host.sounds().is_empty());
    // Burning in the rain away from fire: put out, with the sound.
    let mut body = player_at(Vec3::new(10.5, 64.0, 8.5));
    body.remaining_fire_ticks = 100;
    tick(&mut host, &mut body);
    assert_eq!(body.remaining_fire_ticks, -20);
    assert_eq!(host.sounds().len(), 1);
    // Clear weather: the same fire ignites.
    host.world.context().environment.raining = false;
    let mut body = player_at(Vec3::new(8.5, 64.0, 8.5));
    body.remaining_fire_ticks = -1;
    tick(&mut host, &mut body);
    assert_eq!(body.remaining_fire_ticks, 160);
}

#[test]
fn extinguish_sound() {
    // A burning item entering water: put out with the sound (ambient, 0.7, 1.6 ± 0.4 from
    // the entity random), then back to 0.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:water"));
    world.context().entity_random = JavaRandom::new(11);
    let id = spawn_item(&mut world, Vec3::new(0.5, 0.2, 0.5));
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .remaining_fire_ticks = 120;
    let pos = base(&world, id).pos;
    apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
    assert_eq!(base(&world, id).remaining_fire_ticks, 0);
    let mut random = JavaRandom::new(11);
    let pitch = 1.6 + (random.next_float() - random.next_float()) * 0.4;
    let events = world.context().events.entities.take();
    assert_eq!(
        events,
        [EntityEvent::Sound {
            sound: sound(EXTINGUISH_SOUND),
            source: SoundSource::Ambient,
            pos,
            volume: 0.7,
            pitch,
            except: None,
        }]
    );
    // A burning player stepping into water: the sound in the same pass, players source.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:water"));
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.remaining_fire_ticks = 60;
    tick(&mut host, &mut body);
    let sounds = host.sounds();
    assert_eq!(sounds.len(), 1);
    assert_eq!(sounds[0].1, SoundSource::Players);
    // Freezing that ends (fire clears it) plays it too; a silent entity plays nothing.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:fire"));
    let mut host = Host::new(world);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.ticks_frozen = 10;
    tick(&mut host, &mut body);
    assert_eq!(body.ticks_frozen, 0);
    assert_eq!(host.sounds().len(), 1);
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.ticks_frozen = 10;
    body.silent = true;
    tick(&mut host, &mut body);
    assert!(host.sounds().is_empty());
}

#[test]
fn stored_entity_written_back() {
    // The pass on a stored entity keeps the stuck speed (MV's next move uses it), the fall
    // distance reset and the frozen ticks' synched data.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:powder_snow"));
    let id = spawn_item(&mut world, Vec3::new(0.5, 0.2, 0.5));
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .fall_distance = 2.0;
    apply_recorded_effects(&mut world, id);
    let b = base(&world, id);
    assert_eq!(
        b.physics.stuck_speed_multiplier,
        Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32))
    );
    assert_eq!(b.fall_distance, 0.0);
    assert_eq!(b.ticks_frozen, 1);
    let index = crate::entity::data::index(b.type_id, "DATA_TICKS_FROZEN").unwrap();
    assert_eq!(
        b.data.get(index),
        Some(&crate::entity::data::DataValue::Int(1))
    );
    // A removed entity is left alone; a player from the facts reaches the outbox.
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:cactus"));
    world.add_player(crate::world::PlayerFacts::standing(
        5,
        Vec3::new(1.2, 0.0, 0.5),
    ));
    let feet = Vec3::new(1.2, 0.0, 0.5);
    apply_effects_from_blocks(&mut world, EntityRef::Player(5), &[(feet, feet)]);
    let events = world.context().events.entities.take();
    assert!(matches!(
        events.as_slice(),
        [EntityEvent::PlayerHurt { target: 5, amount, source }] if *amount == 1.0 && source.kind == "minecraft:cactus"
    ));
}

#[test]
fn base_tick_burns_every_20_and_void() {
    // A burning item: `on_fire` 1.0 when the fire ticks are a multiple of 20 (not in lava),
    // one tick less each time; the shared flag follows.
    let mut world = MemoryWorld::new();
    let id = spawn_item(&mut world, Vec3::new(0.5, 10.0, 0.5));
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .remaining_fire_ticks = 21;
    base_tick_stored(&mut world, id, false);
    assert_eq!(base(&world, id).remaining_fire_ticks, 20);
    assert_eq!(health(&world, id), Some(5));
    let flags =
        crate::entity::data::index(base(&world, id).type_id, "DATA_SHARED_FLAGS_ID").unwrap();
    assert_eq!(
        base(&world, id).data.get(flags),
        Some(&crate::entity::data::DataValue::Byte(1))
    );
    base_tick_stored(&mut world, id, false);
    assert_eq!(health(&world, id), Some(4));
    // In lava: no burning hurt, the fall distance halves.
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .remaining_fire_ticks = 40;
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .fall_distance = 3.0;
    base_tick_stored(&mut world, id, true);
    assert_eq!(health(&world, id), Some(4));
    assert_eq!(base(&world, id).fall_distance, 1.5);
    // Burnt out: the flag clears.
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .remaining_fire_ticks = 1;
    base_tick_stored(&mut world, id, false);
    assert_eq!(
        base(&world, id).data.get(flags),
        Some(&crate::entity::data::DataValue::Byte(0))
    );
    // Below min_y − 64: discarded.
    let low = world.min_y() - 65;
    let fallen = spawn_item(&mut world, Vec3::new(0.5, f64::from(low), 0.5));
    base_tick_stored(&mut world, fallen, false);
    assert!(world.context_ref().entities.get(fallen).is_none());
}

/// A tripwire string's inside shape is its outline (`getEntityInsideCollisionShape`): an item
/// half a block above the string does not touch it; one on the string powers it (M10 W5).
#[test]
fn tripwire_touched_through_its_shape() {
    let mut world = MemoryWorld::new();
    let at = BlockPos::new(0, 0, 0);
    world.put(at, st("minecraft:tripwire"));
    let id = spawn_item(&mut world, Vec3::new(0.5, 0.5, 0.5));
    let pos = base(&world, id).pos;
    apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
    assert!(!crate::blocks::families::state::get_bool(
        world.state(at),
        "powered"
    ));
    let low = spawn_item(&mut world, Vec3::new(0.5, 0.0, 0.5));
    let pos = base(&world, low).pos;
    apply_effects_from_blocks(&mut world, EntityRef::Stored(low), &[(pos, pos)]);
    assert!(crate::blocks::families::state::get_bool(
        world.state(at),
        "powered"
    ));
}
