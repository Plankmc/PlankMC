//! Primed TNT (M10 design D18, S2) on [`MemoryWorld`]: the priming sources, the rule's
//! refusal, the fuses, Spigot's cap and Paper's explode-then-discard order.

use plank_data::blocks::{block, default_state};
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::*;
use crate::entity::events::EntityEvent;
use crate::entity::item::SpawnSpec;
use crate::loot::random::LegacyRandom;
use crate::world::PlayerFacts;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

const P: BlockPos = BlockPos::new(8, 64, 8);

/// The primed TNT records, in id order.
fn tnts(world: &MemoryWorld) -> Vec<(EntityBase, PrimedTnt)> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::PrimedTnt(tnt) => Some((e.base.clone(), tnt.clone())),
            _ => None,
        })
        .collect()
}

fn primed_sounds(world: &MemoryWorld) -> usize {
    let primed = crate::blocks::sign::sound_id(PRIMED_SOUND).unwrap();
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter(|e| matches!(e, EntityEvent::Sound { sound, .. } if *sound == primed))
        .count()
}

/// A TNT record at `pos` with `fuse`, no gravity, added to the store.
fn summoned(world: &mut MemoryWorld, pos: Vec3, fuse: i32) -> i32 {
    let mut entity = new_entity(world, pos, None);
    entity.base.no_gravity = true;
    entity.base.motion = Vec3::ZERO;
    if let EntityKind::PrimedTnt(tnt) = &mut entity.kind {
        set_fuse(&mut entity.base, tnt, fuse);
    }
    add_fresh_entity(world, entity)
}

fn fuse_of(world: &MemoryWorld, id: i32) -> Option<i32> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::PrimedTnt(tnt) => Some(tnt.fuse),
        _ => None,
    }
}

fn params(center: Vec3) -> ExplosionParams {
    ExplosionParams {
        center,
        radius: 4.0,
        fire: false,
        interaction: explosion::BlockInteraction::Destroy,
        source: None,
        damage_source: None,
        damage: crate::world::explosion::ExplosionDamage::DEFAULT,
        particles: crate::world::explosion::ExplosionVisuals::DEFAULT,
        sets_impulse: false,
        indirect_source: None,
    }
}

#[test]
fn prime_sources() {
    let tnt = s("tnt");
    let centre = Vec3::new(8.5, 64.0, 8.5);
    // A neighbour's power: primed at the bottom centre, the block removed, the sound.
    let mut world = MemoryWorld::new();
    world.put(P, tnt);
    world.listen(P, 16);
    world.set_block_default(
        BlockPos::new(9, 64, 8),
        s("redstone_block"),
        UpdateFlags::ALL,
    );
    assert_eq!(world.state(P), 0);
    let primed = tnts(&world);
    assert_eq!(primed.len(), 1);
    // GX: priming posts `prime_fuse` at the block, with no source for a powered block.
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].event, GameEvent::PRIME_FUSE);
    assert_eq!(posts[0].origin, block_center(P));
    assert_eq!(posts[0].context, GameEventContext::default());
    let (base, record) = &primed[0];
    assert_eq!(base.pos, centre);
    assert_eq!(record.fuse, DEFAULT_FUSE);
    // S2: 0.02 sideways in a random direction, 0.2 up; no data for a fuse of 80.
    let lateral = (base.motion.x * base.motion.x + base.motion.z * base.motion.z).sqrt();
    assert!((lateral - 0.02).abs() < 1e-9, "{lateral}");
    assert_eq!(base.motion.y, f64::from(0.2_f32));
    assert!(base.data.get(DATA_FUSE).is_none());
    assert_eq!(primed_sounds(&world), 1);
    // The spawn is queued before the sound (S2: the bundle first).
    let events = world.context_ref().events.entities.events();
    let spawned = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Spawned { .. }));
    let sound = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Sound { .. }));
    assert!(spawned < sound, "{events:?}");

    // Placed powered (`onPlace`).
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(7, 64, 8), s("redstone_block"));
    world.set_block_default(P, tnt, UpdateFlags::ALL);
    assert_eq!(world.state(P), 0);
    assert_eq!(tnts(&world).len(), 1);

    // Burnt by fire (`checkBurnOut`): replaced, then primed.
    let mut world = MemoryWorld::new();
    world.put(P, tnt);
    let mut seed = 0;
    while world.state(P) == tnt {
        world.context().random = LegacyRandom::new(seed);
        crate::fire::tick::check_burn_out(&mut world, P, 300, 4);
        seed += 1;
    }
    assert_eq!(tnts(&world).len(), 1);

    // A chain (`wasExploded`): no sound, fuse 10..29.
    let mut world = MemoryWorld::new();
    crate::blocks::tnt::was_exploded(&mut world, tnt, P, &params(centre));
    let primed = tnts(&world);
    assert_eq!(primed.len(), 1);
    assert!((10..30).contains(&primed[0].1.fuse));
    assert_eq!(primed_sounds(&world), 0);

    // Unstable TNT broken by a survival player primes; by a creative player it does not.
    let unstable = block("minecraft:tnt")
        .unwrap()
        .state_with(&[("unstable", "true")])
        .unwrap();
    for (mode, expected) in [(GameMode::Survival, 1), (GameMode::Creative, 0)] {
        let mut world = MemoryWorld::new();
        let mut player = PlayerFacts::standing(500, Vec3::new(0.5, 64.0, 0.5));
        player.game_mode = mode;
        world.add_player(player);
        world.put(P, unstable);
        crate::blocks::tnt::player_will_destroy(&mut world, unstable, P, 500);
        assert_eq!(tnts(&world).len(), expected, "{mode:?}");
    }
    // Plain TNT broken in survival does not.
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(500, Vec3::new(0.5, 64.0, 0.5)));
    crate::blocks::tnt::player_will_destroy(&mut world, tnt, P, 500);
    assert!(tnts(&world).is_empty());
    // Flint and steel, fire charges: `fire::tests::tnt_burnt_out_primes_and_click_primes`;
    // dispensers: `redstone::dispenser::tests::dispenser_primes_tnt`.
}

#[test]
fn tnt_explodes_rule_refusal() {
    let tnt = s("tnt");
    let mut world = MemoryWorld::new();
    world.context().rules.tnt_explodes = false;
    world.put(P, tnt);
    world.set_block_default(
        BlockPos::new(9, 64, 8),
        s("redstone_block"),
        UpdateFlags::ALL,
    );
    // Refused: the block stays, nothing spawns or sounds.
    assert_eq!(world.state(P), tnt);
    assert!(tnts(&world).is_empty());
    assert_eq!(primed_sounds(&world), 0);
    assert_eq!(prime(&mut world, P, None), None);
    assert_eq!(
        spawn_chained(&mut world, P, &params(Vec3::new(8.5, 64.0, 8.5))),
        None
    );
    assert!(world.context_ref().entities.is_empty());
}

#[test]
fn fuse_80_chain_10_29() {
    let mut world = MemoryWorld::new();
    let id = prime(&mut world, P, None).unwrap();
    assert_eq!(fuse_of(&world, id), Some(80));
    // The chain fuse is `nextInt(20) + 10` of the level random, and rides in the data.
    let mut seen = [false; 20];
    for seed in 0..400 {
        let mut world = MemoryWorld::new();
        world.context().random = LegacyRandom::new(seed);
        let mut expected = LegacyRandom::new(seed);
        let id = spawn_chained(&mut world, P, &params(Vec3::new(8.5, 64.0, 8.5))).unwrap();
        let fuse = fuse_of(&world, id).unwrap();
        assert_eq!(fuse, expected.next_int_bounded(20) + 10);
        let entity = world.context_ref().entities.get(id).unwrap();
        assert_eq!(entity.base.data.get(DATA_FUSE), Some(&DataValue::Int(fuse)));
        seen[usize::try_from(fuse - 10).unwrap()] = true;
    }
    assert!(seen.iter().all(|s| *s));
    // A primed TNT explodes after exactly its fuse in ticks.
    let mut world = MemoryWorld::new();
    let id = summoned(&mut world, Vec3::new(8.5, 70.0, 8.5), 5);
    for tick in 1..=5 {
        crate::entity::tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
        world.context().entities.reset_tnt_counter();
        let alive = world.context_ref().entities.get(id).is_some();
        assert_eq!(alive, tick < 5, "tick {tick}");
    }
}

#[test]
fn spigot_cap_100() {
    let mut world = MemoryWorld::new();
    let ids: Vec<i32> = (0..101)
        .map(|i| summoned(&mut world, Vec3::new(f64::from(i) * 2.0, 100.0, 8.5), 50))
        .collect();
    crate::entity::tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    let ticked = ids
        .iter()
        .filter(|id| fuse_of(&world, **id) == Some(49))
        .count();
    assert_eq!(ticked, 100);
    // The 101st (last in the tick list) skipped its tick.
    assert_eq!(fuse_of(&world, ids[100]), Some(50));
    // Without a reset nobody ticks; after the reset 100 tick again.
    crate::entity::tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    assert_eq!(fuse_of(&world, ids[0]), Some(49));
    world.context().entities.reset_tnt_counter();
    crate::entity::tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    assert_eq!(fuse_of(&world, ids[0]), Some(48));
}

/// `PrimedTnt.USED_PORTAL_DAMAGE_CALCULATOR`: a TNT a portal moved does not break Nether
/// portal blocks (they neither resist the blast nor land in its destroyed set), while an
/// ordinary TNT does.
#[test]
fn teleported_tnt_leaves_nether_portal_blocks() {
    let portal_at = BlockPos::new(9, 64, 8);
    let survives = |used: bool| {
        let mut world = MemoryWorld::new();
        world.put(portal_at, s("nether_portal"));
        let id = summoned(&mut world, Vec3::new(8.5, 64.0, 8.5), 1);
        if used {
            let entity = world.context().entities.get_mut(id).expect("the TNT");
            mark_used_portal(entity);
        }
        crate::entity::tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
        world.state(portal_at) == s("nether_portal")
    };
    assert!(!survives(false), "an ordinary blast breaks the portal");
    assert!(survives(true), "a TNT that went through a portal leaves it");
}

/// `usedPortal` is not a saved key: a reloaded TNT is an ordinary one (`readAdditionalSaveData`
/// reads no such field).
#[test]
fn used_portal_is_not_saved() {
    let mut world = MemoryWorld::new();
    let id = summoned(&mut world, Vec3::new(8.5, 64.0, 8.5), 1);
    mark_used_portal(world.context().entities.get_mut(id).expect("the TNT"));
    let entity = world.context().entities.get(id).expect("the TNT");
    let encoded = crate::entity::nbt::encode(entity).expect("encoded");
    assert!(encoded.get("usedPortal").is_none());
    let crate::entity::nbt::Decoded::Record(back) = crate::entity::nbt::decode(&encoded) else {
        panic!("a TNT record");
    };
    let EntityKind::PrimedTnt(tnt) = &back.kind else {
        panic!("a TNT");
    };
    assert!(!tnt.used_portal);
}

#[test]
fn explode_before_discard() {
    let mut world = MemoryWorld::new();
    for x in 4..13 {
        for z in 4..13 {
            world.put(BlockPos::new(x, 63, z), s("dirt"));
        }
    }
    let id = summoned(&mut world, Vec3::new(8.5, 64.0, 8.5), 1);
    // An item beside it, killed by the blast.
    let dirt = ItemStack::of(ItemId::from_name("minecraft:dirt").unwrap(), 1);
    let spec = SpawnSpec {
        pos: [9.5, 64.0, 8.5],
        motion: [0.0; 3],
        pickup_delay: 10,
        thrower: None,
    };
    let item = crate::entity::item::spawn(&mut world, dirt, &spec).unwrap();
    world.context().events.entities.take();
    crate::entity::tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    let events = world.context().events.entities.take();
    let item_removed = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Removed { id, .. } if *id == item))
        .expect("the item killed");
    let first_spawn = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Spawned { .. }))
        .expect("drops");
    let explode = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Explode(_)))
        .expect("explode");
    let removed = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Removed { id: r, .. } if *r == id))
        .expect("the TNT removed");
    // S2: the killed item, then the drops, then `explode`, then the TNT's removal.
    assert!(item_removed < first_spawn, "{events:?}");
    assert!(first_spawn < explode, "{events:?}");
    assert!(explode < removed, "{events:?}");
    let EntityEvent::Explode(outcome) = &events[explode] else {
        unreachable!()
    };
    // The centre is the TNT's position raised by height / 16.
    assert_eq!(outcome.center.y, 64.0 + f64::from(0.98_f32) * 0.0625);
    assert!(!outcome.blocks.is_empty());
    assert!(world.context_ref().entities.get(id).is_none());
}

/// M10b B42: the TNT's hurt of a player carries the TNT's feet as the source position (the
/// shield's blocking angle; the TNT is gone from the store when the hurt is drained), with
/// the TNT as the direct entity and the `explosion` type.
#[test]
fn explosion_hurt_carries_tnt_position() {
    let mut world = MemoryWorld::new();
    let at = Vec3::new(8.5, 64.0, 8.5);
    let id = summoned(&mut world, at, 1);
    world.add_player(PlayerFacts::standing(900, Vec3::new(10.5, 64.0, 8.5)));
    world.context().events.entities.take();
    crate::entity::tick_entities(&mut world, &mut crate::entity::players::NoPlayers);
    let events = world.context().events.entities.take();
    let source = events
        .iter()
        .find_map(|e| match e {
            EntityEvent::PlayerHurt {
                target: 900,
                source,
                ..
            } => Some(source.clone()),
            _ => None,
        })
        .expect("the player hurt");
    assert_eq!(source.kind, "minecraft:explosion");
    assert_eq!(source.direct, Some(EntityRef::Stored(id)));
    assert_eq!(source.causing, None);
    assert_eq!(source.position, Some(at));
    assert!(world.context_ref().entities.get(id).is_none());
}
