//! Tests of the block contact pass (M10 design D11, D24; S5, S12).

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::events::EntityEvent;
use crate::entity::orb::ExperienceOrb;
use crate::entity::physics::movement::FallDamage;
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

    fn is_invulnerable_to(&mut self, _: &ContactBody, _: &DamageSource) -> bool {
        false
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

/// The contact body of a living record at zero health is not alive, so the portal blocks'
/// contact gate (`canUsePortal`) does not record it; above zero health it is alive.
#[test]
fn a_dying_mobs_contact_body_is_not_alive() {
    use plank_nbt::{Compound, Tag};

    fn pig(world: &mut MemoryWorld, health: f32) -> i32 {
        let stored = Compound::new().with("id", "minecraft:pig").with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        );
        let crate::entity::nbt::Decoded::Record(mut record) = crate::entity::nbt::decode(&stored)
        else {
            panic!("a pig decodes");
        };
        record.base.id = world.context().entity_ids.next();
        let EntityKind::Mob(mob) = &mut record.kind else {
            panic!("a pig is a mob");
        };
        mob.living.health = health;
        world.context().entities.add(*record)
    }

    let mut world = MemoryWorld::new();
    let dying = pig(&mut world, 0.0);
    assert!(
        !ContactBody::of_stored(&world, dying).unwrap().alive,
        "zero health is not alive for the contact pass"
    );
    let living = pig(&mut world, 10.0);
    assert!(ContactBody::of_stored(&world, living).unwrap().alive);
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
    let first = expected.next_int_origin_bound(1, 3);
    tick(&mut host, &mut body);
    assert!((1..=2).contains(&first));
    assert_eq!(body.remaining_fire_ticks, fire);
    for _ in 0..5 {
        fire += expected.next_int_origin_bound(1, 3);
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
    // 26.3 plays the level sound even for a silent entity; 26.4 skips it (and sets the
    // 20-tick cooldown).
    tick(&mut host, &mut body);
    assert_eq!(host.sounds().len(), 1, "26.3 silent still plays");
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
        body.ticks_frozen = 10;
        body.silent = true;
        tick(&mut host, &mut body);
        assert!(host.sounds().is_empty(), "26.4 silent skips");
        assert_eq!(body.extinguish_sound_cooldown, 20);
    });
}

/// 26.4's extinguish sound cooldown: a second extinguish within 20 ticks draws and plays
/// nothing; the burning tick counts it down.
#[test]
fn extinguish_sound_cooldown_26_4() {
    use plank_data::{GameVersion, game_data};

    game_data::with_version(GameVersion::V26_4, || {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), st("minecraft:water"));
        world.context().entity_random = JavaRandom::new(5);
        let mut host = Host::new(world);
        let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
        body.remaining_fire_ticks = 60;
        tick(&mut host, &mut body);
        assert_eq!(host.sounds().len(), 1);
        assert_eq!(body.extinguish_sound_cooldown, 20);
        // Burning again at once: put out silently, no pitch draw.
        body.remaining_fire_ticks = 60;
        let before = host.world.context_ref().entity_random.state();
        tick(&mut host, &mut body);
        assert!(body.remaining_fire_ticks < 0, "still put out");
        assert!(host.sounds().is_empty(), "cooldown suppresses the sound");
        assert_eq!(
            host.world.context_ref().entity_random.state(),
            before,
            "no pitch drawn on cooldown"
        );
        // Twenty burning ticks count it down to zero; the next extinguish plays again.
        for _ in 0..20 {
            burn_tick(&mut host, &mut body, false);
        }
        assert_eq!(body.extinguish_sound_cooldown, 0);
        body.remaining_fire_ticks = 60;
        tick(&mut host, &mut body);
        assert_eq!(host.sounds().len(), 1);
    });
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

/// The stored entity's fall after one effects pass over `from` → `to` (in `version`), and the
/// landing it made.
fn effects_fall(
    world: &mut MemoryWorld,
    id: i32,
    from: Vec3,
    to: Vec3,
    accumulate: bool,
    version: plank_data::GameVersion,
) -> (f64, Option<Landing>) {
    plank_data::game_data::with_version(version, || {
        let movement = Movement {
            from,
            to,
            delta: None,
        };
        let landing =
            apply_effects_from_movements(world, EntityRef::Stored(id), &[movement], accumulate);
        (base(world, id).fall_distance, landing)
    })
}

/// 26.4 runs the fall step at the end of the effects pass for stored entities: the movement's
/// y is subtracted as a double, the landing is returned and the fall resets. 26.3 does not
/// (its move did), a player body never does, and the boat's second call does not accumulate.
#[test]
fn fall_step_runs_in_the_effects_pass() {
    use plank_data::{GameVersion, game_data};

    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:stone"));
    let id = spawn_item(&mut world, Vec3::new(0.5, 0.5, 0.5));
    let set = |world: &mut MemoryWorld, fall: f64| {
        let base = &mut world.context().entities.get_mut(id).unwrap().base;
        base.on_ground = true;
        base.fall_distance = fall;
    };
    let (from, to) = (Vec3::new(0.5, 3.0, 0.5), Vec3::new(0.5, 0.5, 0.5));
    // 26.3: the effects pass leaves the fall alone.
    set(&mut world, 3.0);
    let (fall, landing) = effects_fall(&mut world, id, from, to, true, GameVersion::V26_3);
    assert_eq!((fall, landing), (3.0, None));
    // 26.4: 3 + 2.5, landing on the stone, reset.
    set(&mut world, 3.0);
    let (fall, landing) = effects_fall(&mut world, id, from, to, true, GameVersion::V26_4);
    assert_eq!(fall, 0.0);
    let landing = landing.unwrap();
    assert_eq!(landing.pos, BlockPos::new(0, 0, 0));
    assert_eq!(landing.damage, FallDamage::plain(5.5));
    // The boat's second call does not accumulate.
    set(&mut world, 3.0);
    let (fall, landing) = effects_fall(&mut world, id, from, to, false, GameVersion::V26_4);
    assert_eq!((fall, landing), (3.0, None));
    // A player body never takes the 26.4 step (its fall is checked with the move packets).
    let mut host = Host::new(world);
    let mut player = player_at(Vec3::new(0.5, 0.5, 0.5));
    player.on_ground = true;
    player.fall_distance = 3.0;
    let movement = Movement {
        from,
        to,
        delta: None,
    };
    game_data::with_version(GameVersion::V26_4, || {
        apply_effects_to_body(&mut host, &mut player, &[movement], true);
    });
    assert_eq!((player.fall_distance, player.landing), (3.0, None));
}

/// 26.4's fall multiplier reads the heights of the last fluid update kept on the body (the
/// minimum over the fluids with a positive height), not the block at the feet.
#[test]
fn fall_multiplier_reads_the_last_fluid_update() {
    use plank_data::GameVersion;

    let run = |heights: FluidHeights, touched: bool, feet: &str| {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), st("minecraft:stone"));
        world.put(BlockPos::new(0, 1, 0), st(feet));
        let id = spawn_item(&mut world, Vec3::new(0.5, 1.2, 0.5));
        {
            let base = &mut world.context().entities.get_mut(id).unwrap().base;
            base.on_ground = false;
            base.fall_distance = 10.0;
            base.physics.fluid_heights = heights;
            base.physics.touched_water = touched;
        }
        let from = Vec3::new(0.5, 1.2, 0.5);
        let to = Vec3::new(0.5, 0.7, 0.5);
        effects_fall(&mut world, id, from, to, true, GameVersion::V26_4).0
    };
    // Lava height 0.5 with stone at the feet: halves.
    let lava = FluidHeights {
        lava: 0.5,
        ..FluidHeights::default()
    };
    assert!((run(lava, false, "minecraft:stone") - 10.5 * 0.5).abs() < 1e-9);
    // A lava block at the feet with no height: 1.
    assert_eq!(run(FluidHeights::default(), false, "minecraft:lava"), 10.5);
    // Water height: 0.
    let water = FluidHeights {
        water: 0.1,
        ..FluidHeights::default()
    };
    assert_eq!(run(water, false, "minecraft:stone"), 0.0);
    // Both: the minimum.
    let both = FluidHeights {
        water: 0.1,
        lava: 0.5,
        ..FluidHeights::default()
    };
    assert_eq!(run(both, false, "minecraft:stone"), 0.0);
    // A water touched while moving zeroes even with no fluid left at the end.
    assert_eq!(run(FluidHeights::default(), true, "minecraft:stone"), 0.0);
}

/// The water mark of a stored entity is the one the inside pass of the call set; it stays on
/// the body until the next fluid update (26.4).
#[test]
fn touched_water_stays_until_the_fluid_update() {
    use plank_data::GameVersion;

    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 1, 0), st("minecraft:water"));
    let id = spawn_item(&mut world, Vec3::new(0.5, 0.2, 0.5));
    let through = (Vec3::new(0.5, 2.5, 0.5), Vec3::new(0.5, 0.2, 0.5));
    // 26.3 does not mark.
    plank_data::game_data::with_version(GameVersion::V26_3, || {
        apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[through]);
    });
    assert!(!base(&world, id).physics.touched_water);
    // 26.4: the pass through the water marks.
    plank_data::game_data::with_version(GameVersion::V26_4, || {
        apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[through]);
    });
    assert!(base(&world, id).physics.touched_water);
    // A pass that touches nothing keeps it.
    let pos = base(&world, id).pos;
    plank_data::game_data::with_version(GameVersion::V26_4, || {
        apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
    });
    assert!(base(&world, id).physics.touched_water);
    // The next fluid update clears it.
    plank_data::game_data::with_version(GameVersion::V26_4, || {
        crate::entity::physics::fluid::update_fluid_state(&mut world, EntityRef::Stored(id));
    });
    assert!(!base(&world, id).physics.touched_water);
}

/// A stored ender pearl at `pos` owned by the player whose UUID is `owner`.
fn spawn_pearl(world: &mut MemoryWorld, pos: Vec3, owner: i32) -> i32 {
    use crate::entity::projectile::Projectile;
    let id = world.context().entity_ids.next();
    let type_id = type_id("minecraft:ender_pearl");
    let info = crate::entity::types::info(type_id).unwrap();
    let mut base = EntityBase::new(id, 0, type_id, pos, info.width, info.height);
    base.tick_count = 1;
    let mut projectile = Projectile::for_type("minecraft:ender_pearl").unwrap();
    projectile.common.owner = Some(u128::from(owner.cast_unsigned()));
    world.context().entities.add(Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    });
    id
}

/// `ThrownEnderpearl.onInsideBlock`: a thrown pearl inside an end gateway forwards the block
/// to its player owner: the `enter_block` trigger in both versions, and in 26.4 the owner's
/// fall distance reset (an end gateway is a fall-damage-resetting portal).
#[test]
fn a_pearl_forwards_an_end_gateway_to_its_owner() {
    use plank_data::{GameVersion, game_data};

    let run = || {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), st("minecraft:end_gateway"));
        world.add_player(PlayerFacts::standing(5, Vec3::new(10.0, 0.0, 10.0)));
        let id = spawn_pearl(&mut world, Vec3::new(0.5, 0.5, 0.5), 5);
        let mut body = ContactBody::of_stored(&world, id).unwrap();
        let movements = still(&body);
        let mut host = Host::new(world);
        apply_effects_to_body(&mut host, &mut body, &movements, true);
        host.world.context().events.entities.take()
    };
    let forwarded = |events: &[EntityEvent], reset: bool| {
        events.iter().any(|event| {
            matches!(event, EntityEvent::PlayerInsideBlock { player: 5, state, reset_fall }
                if *state == st("minecraft:end_gateway") && *reset_fall == reset)
        })
    };
    // 26.3: the trigger only.
    let events = run();
    assert!(forwarded(&events, false), "{events:?}");
    // 26.4: the trigger and the fall reset.
    game_data::with_version(GameVersion::V26_4, || {
        let events = run();
        assert!(forwarded(&events, true), "{events:?}");
    });
}

/// The inside pass runs before the fall step: a `#fall_damage_resetting` block passed through
/// resets the fall before the move's y is added, so the landing counts only the move.
#[test]
fn inside_effects_run_before_the_fall_landing() {
    use plank_data::GameVersion;

    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:stone"));
    world.put(BlockPos::new(0, 2, 0), st("minecraft:cobweb"));
    let id = spawn_item(&mut world, Vec3::new(0.5, 0.5, 0.5));
    {
        let base = &mut world.context().entities.get_mut(id).unwrap().base;
        base.on_ground = true;
        base.fall_distance = 3.0;
    }
    let from = Vec3::new(0.5, 5.0, 0.5);
    let to = Vec3::new(0.5, 0.5, 0.5);
    let (fall, landing) = effects_fall(&mut world, id, from, to, true, GameVersion::V26_4);
    assert_eq!(fall, 0.0);
    // The cobweb reset the 3, then the 4.5 move: the landing is 4.5, not 7.5.
    assert_eq!(landing.unwrap().damage, FallDamage::plain(4.5));
}

/// Lava: 26.3 halves the fall in the base tick and does not multiply it in the move; 26.4
/// drops the base tick's halving and the fall step multiplies by 0.5. After one and three
/// ticks the exact distances differ (a half of the sum each tick against a half then add).
#[test]
fn lava_fall_after_one_and_three_ticks() {
    use plank_data::{GameVersion, game_data};

    let run = |version: GameVersion, ticks: usize| {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 0, 0), st("minecraft:lava"));
            let id = spawn_item(&mut world, Vec3::new(0.5, 0.5, 0.5));
            {
                let base = &mut world.context().entities.get_mut(id).unwrap().base;
                base.fall_distance = 8.0;
                base.on_ground = false;
                base.physics.fluid_heights = FluidHeights {
                    lava: 1.0,
                    ..FluidHeights::default()
                };
            }
            for _ in 0..ticks {
                base_tick_stored(&mut world, id, true);
                update_fall_distance(&mut world, id, -2.0);
            }
            base(&world, id).fall_distance
        })
    };
    // 26.3: 8 × ½ + 2 = 6, 6 × ½ + 2 = 5, 5 × ½ + 2 = 4.5.
    assert_eq!(run(GameVersion::V26_3, 1), 6.0);
    assert_eq!(run(GameVersion::V26_3, 3), 4.5);
    // 26.4: (8 + 2) × ½ = 5, (5 + 2) × ½ = 3.5, (3.5 + 2) × ½ = 2.75.
    assert_eq!(run(GameVersion::V26_4, 1), 5.0);
    assert_eq!(run(GameVersion::V26_4, 3), 2.75);
}

/// A silent player: the sounds of `Entity.playSound(sound, volume, pitch)` are heard (the
/// player's override does not read the flag), the lava burn is not (`lavaHurt` reads it).
#[test]
fn a_silent_players_contact_sounds() {
    let mut world = MemoryWorld::new();
    let mut body = player_at(Vec3::new(0.5, 0.0, 0.5));
    body.silent = true;
    let sound = "minecraft:entity.player.splash";
    play_entity_sound(&mut world, &body, sound, 1.0, 1.0);
    assert_eq!(world.context().events.entities.events().len(), 1);
    play_sound(&mut world, &body, BURN_SOUND, 0.4, 2.0);
    assert_eq!(world.context().events.entities.events().len(), 1);
}
