//! Thrown items (M10b design B20, B21, B23, B24; package PT): snowballs, eggs, ender pearls,
//! experience bottles, splash and lingering potions on `MemoryWorld` with a recording port.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test data"
)]

use std::sync::Arc;

use plank_data::blocks::default_state;
use plank_items::components::potion::PotionContents;
use plank_items::registry::Ref;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::potion::{self, box_distance_sqr, splash_duration};
use super::super::{Projectile, ProjectileKind, get_mut, weapon_of};
use super::{ice_ball_hit, thrown_amount};
use crate::blocks::families::state::{get_bool, with_bool};
use crate::entity::events::EntityEvent;
use crate::entity::players::{HitKnockback, PlayerChange, PlayerHit, PlayerLiving, PlayerPort};
use crate::entity::{Entity, EntityBase, EntityKind, add_fresh_entity, tick_entities, types};
use crate::living::damage::HurtOutcome;
use crate::util::java_random::JavaRandom;
use crate::world::memory::{MemoryPlayers, MemoryWorld};
use crate::world::{BlockWorld, PlayerFacts};

// =============================================================================================
// Helpers
// =============================================================================================

/// What the port was asked, with the number of outbox events queued at the time (the
/// application drains them first, so they come before the call's packets).
#[derive(Debug, Clone, PartialEq)]
enum Call {
    Hurt(i32, PlayerHit),
    Apply(i32, PlayerChange),
}

/// [`MemoryPlayers`] that records every call.
struct Recording {
    inner: MemoryPlayers,
    log: Vec<(Call, usize)>,
}

impl PlayerPort for Recording {
    fn living(&self, player: i32) -> Option<PlayerLiving> {
        self.inner.living(player)
    }

    fn sleeping(&self, player: i32) -> Option<crate::entity::players::SleepInfo> {
        self.inner.sleeping(player)
    }

    fn hurt(&mut self, world: &mut dyn BlockWorld, player: i32, hit: &PlayerHit) -> HurtOutcome {
        let queued = world.context_ref().events.entities.events().len();
        self.log.push((Call::Hurt(player, hit.clone()), queued));
        self.inner.hurt(world, player, hit)
    }

    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
        let queued = world.context_ref().events.entities.events().len();
        self.log.push((Call::Apply(player, change.clone()), queued));
        self.inner.apply(world, player, change);
    }
}

fn new_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world
}

fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

fn stone(world: &mut MemoryWorld, x: i32, y: i32, z: i32) {
    world.put(
        BlockPos::new(x, y, z),
        default_state("minecraft:stone").unwrap(),
    );
}

/// A floor of stone at `y` over x and z in −3..=3.
fn floor(world: &mut MemoryWorld, y: i32) {
    for x in -3..=3 {
        for z in -3..=3 {
            stone(world, x, y, z);
        }
    }
}

fn stack(name: &str) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

/// A `potion_item` (splash or lingering) of `potion`.
fn potion_stack(item: &str, potion: &str) -> ItemStack {
    let mut stack = stack(item);
    stack.set(
        ComponentType::POTION_CONTENTS,
        ComponentValue::PotionContents(Arc::new(PotionContents {
            potion: Some(Ref::from_name(potion).unwrap()),
            ..PotionContents::default()
        })),
    );
    stack
}

/// A projectile of type `name` at `pos` with `motion` (owner `owner`), added to the world.
fn throw(world: &mut MemoryWorld, name: &str, pos: Vec3, motion: Vec3, owner: Option<u128>) -> i32 {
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
    let mut projectile = Projectile::for_type(name).unwrap();
    projectile.common.owner = owner;
    let entity = Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    };
    add_fresh_entity(world, entity)
}

fn set_stack(world: &mut MemoryWorld, id: i32, stack: ItemStack) {
    match &mut get_mut(world, id).unwrap().kind {
        ProjectileKind::SplashPotion(thrown)
        | ProjectileKind::LingeringPotion(thrown)
        | ProjectileKind::Snowball(thrown) => thrown.stack = stack,
        _ => panic!("not a thrown item"),
    }
}

fn add_player(world: &mut MemoryWorld, id: i32, feet: Vec3) {
    world.add_player(PlayerFacts::standing(id, feet));
}

fn recording(world: &MemoryWorld) -> Recording {
    Recording {
        inner: world.memory_players().clone(),
        log: Vec::new(),
    }
}

/// One entity phase with `port` (the server tick advanced, as `MemoryWorld::step` does).
fn phase(world: &mut MemoryWorld, port: &mut Recording) {
    let server_tick = world.context_ref().entities.activation.server_tick() + 1;
    world
        .context()
        .entities
        .activation
        .set_server_tick(server_tick);
    tick_entities(world, port);
}

fn alive(world: &MemoryWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some()
}

/// Entity phases until `id` leaves the level (at most `max`); the outbox events of the last
/// phase, and the projectile's position at the start of that phase.
fn run_until_gone(
    world: &mut MemoryWorld,
    port: &mut Recording,
    id: i32,
    max: u32,
) -> (Vec<EntityEvent>, Vec3) {
    for _ in 0..max {
        let start = world.context_ref().entities.get(id).unwrap().base.pos;
        port.log.clear();
        world.context().events.entities.take();
        phase(world, port);
        if !alive(world, id) {
            return (world.context().events.entities.take(), start);
        }
    }
    panic!("projectile {id} still flying after {max} ticks");
}

fn index_of(events: &[EntityEvent], wanted: impl Fn(&EntityEvent) -> bool) -> usize {
    events
        .iter()
        .position(wanted)
        .unwrap_or_else(|| panic!("no such event in {events:?}"))
}

fn level_events(events: &[EntityEvent]) -> Vec<(i32, i32)> {
    events
        .iter()
        .filter_map(|event| match event {
            EntityEvent::LevelEvent { event, data, .. } => Some((*event, *data)),
            _ => None,
        })
        .collect()
}

fn sound_name(id: u32) -> String {
    plank_data::registry::static_registry("minecraft:sound_event")
        .and_then(|registry| registry.entry(id))
        .unwrap()
        .to_owned()
}

fn effect_id(name: &str) -> u32 {
    u32::from(plank_data::effects::mob_effect_id(name).unwrap())
}

// =============================================================================================
// Snowballs and eggs (B20)
// =============================================================================================

/// B20: a snowball or an egg that lands sends entity event 3, then its removal; one that hits a
/// player hurts it with `thrown` 0 (refused: no health lost) before the event.
#[test]
fn snowball_egg_event_3_then_remove() {
    for name in ["minecraft:snowball", "minecraft:egg"] {
        let mut world = new_world();
        floor(&mut world, 63);
        let id = throw(&mut world, name, v(0.5, 66.0, 0.5), v(0.0, -0.5, 0.0), None);
        let mut port = recording(&world);
        let (events, _) = run_until_gone(&mut world, &mut port, id, 40);
        let event = index_of(
            &events,
            |e| matches!(e, EntityEvent::EntityEvent { id: i, event: 3 } if *i == id),
        );
        let removed = index_of(
            &events,
            |e| matches!(e, EntityEvent::Removed { id: i, .. } if *i == id),
        );
        assert!(event < removed, "{name}: {events:?}");
    }

    // On a player: the hurt first (thrown 0, direct the snowball, causing the thrower).
    let mut world = new_world();
    add_player(&mut world, 5, v(0.5, 64.0, 0.5));
    add_player(&mut world, 6, v(0.5, 64.0, 20.5));
    let id = throw(
        &mut world,
        "minecraft:snowball",
        v(0.5, 65.0, 3.5),
        v(0.0, 0.0, -1.0),
        Some(6),
    );
    let mut port = recording(&world);
    let (events, _) = run_until_gone(&mut world, &mut port, id, 10);
    let [(Call::Hurt(5, hit), queued)] = port.log.as_slice() else {
        panic!("one hurt: {:?}", port.log);
    };
    assert_eq!(*queued, 0, "nothing queued before the hurt");
    assert_eq!(hit.source.kind, "minecraft:thrown");
    assert_eq!(hit.amount, 0.0);
    assert_eq!(
        hit.source.direct,
        Some(crate::entity::EntityRef::Stored(id))
    );
    assert_eq!(
        hit.source.causing,
        Some(crate::entity::EntityRef::Player(6))
    );
    assert!(matches!(hit.knockback, HitKnockback::Direction { .. }));
    assert_eq!(port.inner.get(5).unwrap().state.health, 20.0);
    assert_eq!(
        port.inner.get(5).unwrap().motion,
        Vec3::ZERO,
        "26.3 refuses the zero-damage hit"
    );
    assert!(matches!(
        events[0],
        EntityEvent::EntityEvent { event: 3, .. }
    ));

    // 26.4: the snowball is a ThrowableBallProjectile whose weapon is its item, so the
    // zero-damage hit passes Player.hurtServer and knocks the victim back (no damage).
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut world = new_world();
        add_player(&mut world, 5, v(0.5, 64.0, 0.5));
        add_player(&mut world, 6, v(0.5, 64.0, 20.5));
        let id = throw(
            &mut world,
            "minecraft:snowball",
            v(0.5, 65.0, 3.5),
            v(0.0, 0.0, -1.0),
            Some(6),
        );
        let mut port = recording(&world);
        let _ = run_until_gone(&mut world, &mut port, id, 10);
        let victim = port.inner.get(5).unwrap();
        assert_ne!(victim.motion, Vec3::ZERO, "the knockback ran");
        assert_eq!(victim.state.health, 20.0, "still no damage");
    });
}

/// `Projectile.onHit`'s `projectile_land` for the throwable kinds and the potions: at the
/// block centre for a block hit, with the projectile as the source and the block's state,
/// posted by the hit that removes them.
#[test]
fn projectile_land_posts_for_throwables_and_potions() {
    use crate::entity::EntityRef;
    use crate::world::game_event::{GameEvent, block_center};

    for name in ["minecraft:snowball", "minecraft:egg"] {
        let mut world = new_world();
        floor(&mut world, 63);
        world.listen(BlockPos::new(0, 63, 0), 16);
        let id = throw(&mut world, name, v(0.5, 66.0, 0.5), v(0.0, -0.5, 0.0), None);
        let mut port = recording(&world);
        let _ = run_until_gone(&mut world, &mut port, id, 40);
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::PROJECTILE_SHOOT, GameEvent::PROJECTILE_LAND],
            "{name} posts its landing"
        );
        assert_eq!(posts[1].origin, block_center(BlockPos::new(0, 63, 0)));
        assert_eq!(posts[1].context.source, Some(EntityRef::Stored(id)));
        assert!(posts[1].context.affected_state.is_some());
    }

    let mut world = new_world();
    floor(&mut world, 63);
    world.listen(BlockPos::new(0, 63, 0), 16);
    let id = throw(
        &mut world,
        "minecraft:splash_potion",
        v(0.5, 66.0, 0.5),
        v(0.0, -0.5, 0.0),
        None,
    );
    set_stack(
        &mut world,
        id,
        potion_stack("minecraft:splash_potion", "minecraft:swiftness"),
    );
    let mut port = recording(&world);
    let _ = run_until_gone(&mut world, &mut port, id, 40);
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::PROJECTILE_SHOOT, GameEvent::PROJECTILE_LAND],
        "the splash potion posts its landing"
    );
    assert_eq!(posts[1].context.source, Some(EntityRef::Stored(id)));
}

/// B20 (Paper): an egg's hit draws `nextInt(8)` and always `nextInt(32)` from the entity
/// random; this seed does not hatch, so nothing spawns.
#[test]
fn egg_draws_both_rolls() {
    let mut world = new_world();
    floor(&mut world, 63);
    let id = throw(
        &mut world,
        "minecraft:egg",
        v(0.5, 64.5, 0.5),
        v(0.0, -0.5, 0.0),
        None,
    );
    world.context().entity_random = JavaRandom::new(42);
    let mut port = recording(&world);
    let (events, _) = run_until_gone(&mut world, &mut port, id, 10);
    let mut expected = JavaRandom::new(42);
    let _ = (expected.next_int(8), expected.next_int(32));
    assert_eq!(
        world.context().entity_random.next_long(),
        expected.next_long(),
        "exactly the two rolls were drawn"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EntityEvent::Spawned { .. }))
    );
}

/// M11a CC: a hatching egg (`nextInt(8) == 0`) asks the thrower's `player.egg_throw` hook,
/// then adds one chick (four when `nextInt(32) == 0`): babies of the egg's variant at the
/// egg, spawn reason `EGG`, all before entity event 3. A hook may stop the hatching.
#[test]
fn egg_hatches_chicks() {
    use crate::entity::mob::species::Species;
    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, Call as HookCall, RecordingHooks};

    let seed_for = |four: bool| {
        (0_i64..10_000_000)
            .map(|k| k * 7919 + 13)
            .find(|&seed| {
                let mut r = JavaRandom::new(seed);
                r.next_int(8) == 0 && (r.next_int(32) == 0) == four
            })
            .unwrap()
    };
    for (four, count, stopped) in [(false, 1, false), (true, 4, false), (false, 0, true)] {
        let mut world = new_world();
        floor(&mut world, 63);
        add_player(&mut world, 5, v(3.5, 64.0, 3.5));
        let hooks = Arc::new(RecordingHooks::new());
        world.context().hooks = hooks.clone();
        if stopped {
            hooks.answer(
                HookId::EggThrow,
                Answer::Hatch(crate::hooks::HatchChange {
                    hatching: false,
                    count: 4,
                    entity_type: "minecraft:chicken",
                }),
            );
        }
        let id = throw(
            &mut world,
            "minecraft:egg",
            v(0.5, 64.5, 0.5),
            v(0.0, -0.5, 0.0),
            Some(5),
        );
        if let ProjectileKind::Egg(thrown) = &mut get_mut(&mut world, id).unwrap().kind {
            thrown.stack = stack("minecraft:brown_egg");
        }
        world.context().entity_random = JavaRandom::new(seed_for(four));
        let mut port = recording(&world);
        let (events, _) = run_until_gone(&mut world, &mut port, id, 10);
        let chicks: Vec<&Entity> = world
            .context_ref()
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Mob(_)))
            .collect();
        assert_eq!(chicks.len(), count, "four: {four}, stopped: {stopped}");
        for chick in &chicks {
            let EntityKind::Mob(mob) = &chick.kind else {
                unreachable!()
            };
            assert!(mob.is_baby());
            assert!(matches!(&mob.species, Species::Chicken(c) if c.variant == "minecraft:warm"));
            assert!(
                (chick.base.pos.y - 64.0).abs() < 1e-3,
                "{:?}",
                chick.base.pos
            );
            assert_eq!(chick.base.width, 0.3);
        }
        let throws: Vec<_> = hooks
            .calls_of(HookId::EggThrow)
            .into_iter()
            .filter_map(|call| match call {
                HookCall::EggThrow(_, event) => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(throws.len(), 1);
        assert!(throws[0].hatching);
        assert_eq!(throws[0].count, if four { 4 } else { 1 });
        assert_eq!(throws[0].player.entity_id, 5);
        assert_eq!(hooks.calls_of(HookId::EntitySpawn).len(), count);
        if count > 0 {
            let spawned = index_of(&events, |e| matches!(e, EntityEvent::Spawned { .. }));
            let broke = index_of(
                &events,
                |e| matches!(e, EntityEvent::EntityEvent { id: i, event: 3 } if *i == id),
            );
            assert!(spawned < broke);
        }
    }
}

// =============================================================================================
// Ender pearls (B21)
// =============================================================================================

/// Sets up a player 5 on a floor and a pearl it threw that falls onto the floor.
fn pearl_scene() -> (MemoryWorld, i32) {
    let mut world = new_world();
    floor(&mut world, 63);
    add_player(&mut world, 5, v(-2.5, 64.0, -2.5));
    let id = throw(
        &mut world,
        "minecraft:ender_pearl",
        v(1.5, 67.0, 1.5),
        v(0.2, -0.3, 0.0),
        Some(5),
    );
    (world, id)
}

/// B21 (X1 S6): the owner lands at the pearl's position at the start of its hitting tick,
/// keeping its rotation.
#[test]
fn pearl_teleports_to_start_of_tick_pos() {
    let (mut world, id) = pearl_scene();
    let mut port = recording(&world);
    let (_, start) = run_until_gone(&mut world, &mut port, id, 40);
    let teleport = port.log.iter().find_map(|(call, _)| match call {
        Call::Apply(
            5,
            PlayerChange::Teleport {
                pos, keep_rotation, ..
            },
        ) => Some((*pos, *keep_rotation)),
        _ => None,
    });
    assert_eq!(teleport, Some((start, true)));
    assert_eq!(port.inner.get(5).unwrap().facts.feet, start);
    assert!(start.y > 64.0, "the start of the tick, above the floor");
}

/// B21 (X1 S6): the teleport, then 5 `ender_pearl` damage with no cause, no direct entity and
/// no knockback, then `entity.player.teleport` (PLAYERS) at the destination, then the pearl's
/// removal.
#[test]
fn pearl_damage_5_sound_order_s6() {
    let (mut world, id) = pearl_scene();
    let mut port = recording(&world);
    let (events, start) = run_until_gone(&mut world, &mut port, id, 40);
    let [
        (Call::Apply(5, PlayerChange::Teleport { .. }), t),
        (Call::Hurt(5, hit), h),
    ] = port.log.as_slice()
    else {
        panic!("teleport then hurt: {:?}", port.log);
    };
    assert_eq!((t, h), (&0, &0));
    assert_eq!(hit.source.kind, "minecraft:ender_pearl");
    assert_eq!((hit.source.direct, hit.source.causing), (None, None));
    assert_eq!(hit.amount, 5.0);
    assert_eq!(hit.knockback, HitKnockback::None);
    assert_eq!(port.inner.get(5).unwrap().state.health, 15.0);
    let EntityEvent::Sound {
        sound,
        source,
        pos,
        volume,
        pitch,
        except,
    } = &events[0]
    else {
        panic!("the sound first: {events:?}");
    };
    assert_eq!(sound_name(*sound), "minecraft:entity.player.teleport");
    assert_eq!(*source, crate::world::events::SoundSource::Players);
    assert_eq!((*pos, *volume, *pitch, *except), (start, 1.0, 1.0, None));
    assert!(matches!(events[1], EntityEvent::Removed { id: i, .. } if i == id));
}

/// A sleeping owner is not teleported: its pearl just goes, on both versions (measured on
/// the Paper 26.3 and 26.4 servers).
#[test]
fn pearl_of_a_sleeping_owner_does_nothing() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut world, id) = pearl_scene();
            let mut port = recording(&world);
            port.inner.set_sleeping(
                5,
                Some(crate::entity::players::SleepInfo {
                    pos: BlockPos::new(-3, 64, -3),
                    timer: 0,
                }),
            );
            let (events, _) = run_until_gone(&mut world, &mut port, id, 40);
            assert!(port.log.is_empty(), "{version:?}: {:?}", port.log);
            assert!(
                matches!(events.as_slice(), [EntityEvent::Removed { .. }]),
                "{version:?}: {events:?}"
            );
        });
    }
}

/// B21: a pearl whose owner is a dead player vanishes with `ender_pearls_vanish_on_death`;
/// with the rule off it flies on.
#[test]
fn pearl_vanishes_with_dead_owner() {
    for vanish in [true, false] {
        let mut world = new_world();
        let mut facts = PlayerFacts::standing(5, v(0.5, 64.0, 0.5));
        facts.alive = false;
        world.add_player(facts);
        world.context().rules.ender_pearls_vanish_on_death = vanish;
        let id = throw(
            &mut world,
            "minecraft:ender_pearl",
            v(20.5, 90.0, 0.5),
            v(0.5, 0.0, 0.0),
            Some(5),
        );
        let mut port = recording(&world);
        phase(&mut world, &mut port);
        assert_eq!(alive(&world, id), !vanish, "vanish {vanish}");
        assert!(port.log.is_empty());
    }
}

/// B22: a player's live pearl asks for its owner's ticket on its first tick, then every 40
/// ticks, and whenever it changes chunk; a pearl without a player owner never asks.
#[test]
fn pearl_ticket_event_on_chunk_change() {
    let mut world = new_world();
    add_player(&mut world, 5, v(0.5, 64.0, 40.5));
    let id = throw(
        &mut world,
        "minecraft:ender_pearl",
        v(14.0, 100.0, 0.5),
        v(1.0, 0.0, 0.0),
        Some(5),
    );
    let orphan = throw(
        &mut world,
        "minecraft:ender_pearl",
        v(14.0, 100.0, 8.5),
        v(1.0, 0.0, 0.0),
        None,
    );
    for pearl in [id, orphan] {
        world
            .context()
            .entities
            .get_mut(pearl)
            .unwrap()
            .base
            .no_gravity = true;
    }
    let chunk = |pos: Vec3| ChunkPos::new((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4);
    let mut port = recording(&world);
    let mut changes = 0;
    for tick in 1..=45 {
        let before = world.context_ref().entities.get(id).unwrap().base.pos;
        world.context().events.entities.take();
        phase(&mut world, &mut port);
        let after = world.context_ref().entities.get(id).unwrap().base.pos;
        let tickets: Vec<(u128, ChunkPos)> = world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .filter_map(|event| match event {
                EntityEvent::PearlTicket { owner, chunk } => Some((owner, chunk)),
                _ => None,
            })
            .collect();
        let moved = chunk(before) != chunk(after);
        changes += i32::from(moved);
        let expected = if tick % 40 == 1 || moved {
            vec![(5, chunk(after))]
        } else {
            Vec::new()
        };
        assert_eq!(tickets, expected, "tick {tick}");
    }
    assert!(changes >= 2, "the pearl crossed chunks");
}

// =============================================================================================
// Experience bottles (B23)
// =============================================================================================

/// B23: 3 to 11 experience, level events 2002 (−13083194) and 1053, the removal, then the orbs:
/// a quarter block along the face normal, moving along it; for an entity hit, against the
/// bottle's motion.
#[test]
fn xp_bottle_3_to_11_with_direction() {
    let mut totals = std::collections::BTreeSet::new();
    for seed in 0..40 {
        let mut world = new_world();
        floor(&mut world, 63);
        world.context().entity_random = JavaRandom::new(seed);
        let id = throw(
            &mut world,
            "minecraft:experience_bottle",
            v(0.5, 64.6, 0.5),
            v(0.0, -0.4, 0.0),
            None,
        );
        let mut port = recording(&world);
        let (events, _) = run_until_gone(&mut world, &mut port, id, 10);
        assert_eq!(level_events(&events), [(2002, -13_083_194), (1053, 0)]);
        let removed = index_of(
            &events,
            |e| matches!(e, EntityEvent::Removed { id: i, .. } if *i == id),
        );
        let mut total = 0;
        for (index, event) in events.iter().enumerate() {
            if let EntityEvent::Spawned { id: orb } = event {
                assert!(index > removed, "orbs after the bottle's removal");
                let entity = world.context_ref().entities.get(*orb).unwrap();
                let EntityKind::ExperienceOrb(value) = &entity.kind else {
                    panic!("an orb");
                };
                total += value.value * value.count;
                assert!(entity.base.motion.y >= 0.0);
                assert!(
                    (entity.base.pos.y - 64.25).abs() < 1e-9,
                    "{:?}",
                    entity.base.pos
                );
            }
        }
        assert!((3..=11).contains(&total), "{total}");
        totals.insert(total);
    }
    assert!(totals.len() > 3, "the amount varies: {totals:?}");

    // An entity hit: against the bottle's motion.
    let mut world = new_world();
    add_player(&mut world, 5, v(0.5, 64.0, 0.5));
    let id = throw(
        &mut world,
        "minecraft:experience_bottle",
        v(3.5, 65.0, 0.5),
        v(-1.0, 0.0, 0.0),
        None,
    );
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .no_gravity = true;
    let mut port = recording(&world);
    let (events, _) = run_until_gone(&mut world, &mut port, id, 10);
    assert!(port.log.is_empty(), "no damage from a bottle");
    for event in &events {
        if let EntityEvent::Spawned { id: orb } = event {
            let base = &world.context_ref().entities.get(*orb).unwrap().base;
            assert!(base.motion.x >= 0.0, "turned along +x: {:?}", base.motion);
            assert!(
                base.pos.x > 0.8 + 0.2,
                "a quarter block out of the hit point: {:?}",
                base.pos
            );
        }
    }
}

// =============================================================================================
// Splash potions (B24)
// =============================================================================================

fn splash_on_floor(potion: &str, silent: bool) -> Vec<EntityEvent> {
    let mut world = new_world();
    floor(&mut world, 63);
    let id = throw(
        &mut world,
        "minecraft:splash_potion",
        v(0.5, 65.0, 0.5),
        v(0.0, -0.5, 0.0),
        None,
    );
    set_stack(
        &mut world,
        id,
        potion_stack("minecraft:splash_potion", potion),
    );
    world.context().entities.get_mut(id).unwrap().base.silent = silent;
    let mut port = recording(&world);
    run_until_gone(&mut world, &mut port, id, 20).0
}

/// B24: a splash sends 2002 then 1053 with the potion colour; a base potion with an instant
/// effect 2007 then 1054; a silent potion no sound event.
#[test]
fn splash_2002_1053_and_instant_2007_1054() {
    let swiftness = potion::color(&potion::contents_of(&potion_stack(
        "minecraft:splash_potion",
        "minecraft:swiftness",
    )));
    assert_ne!(swiftness, potion::BASE_POTION_COLOR);
    assert_eq!(
        level_events(&splash_on_floor("minecraft:swiftness", false)),
        [(2002, swiftness), (1053, 0)]
    );
    let healing = potion::color(&potion::contents_of(&potion_stack(
        "minecraft:splash_potion",
        "minecraft:healing",
    )));
    assert_eq!(
        level_events(&splash_on_floor("minecraft:healing", false)),
        [(2007, healing), (1054, 0)]
    );
    assert_eq!(
        level_events(&splash_on_floor("minecraft:water", true)),
        [(2002, potion::BASE_POTION_COLOR)]
    );
    // Strength's colour as X1 S11 saw it on the lingering potion.
    let strength = potion::contents_of(&potion_stack(
        "minecraft:splash_potion",
        "minecraft:strength",
    ));
    assert_eq!(potion::color(&strength), -14_592);
}

/// B24: the scale `1 − √d²/4` from the box distance (the target's box inflated by the
/// margin), durations `(int)(scale × d × duration_scale + 0.5)`, at most 20 ticks skipped,
/// instant effects at the scale.
#[test]
fn splash_effect_scale_and_duration() {
    assert_eq!(splash_duration(3600, 1.0, 1.0), 3600);
    assert_eq!(splash_duration(3600, 0.5, 1.0), 1800);
    assert_eq!(splash_duration(25, 0.81, 1.0), 20);
    assert_eq!(splash_duration(-1, 0.3, 1.0), -1);
    let a = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    assert_eq!(box_distance_sqr(&a, &[2.0, 0.0, 0.0, 3.0, 1.0, 1.0]), 1.0);
    assert_eq!(box_distance_sqr(&a, &[0.5, 0.5, 0.5, 3.0, 3.0, 3.0]), 0.0);
    assert_eq!(box_distance_sqr(&a, &[2.0, 3.0, 0.0, 3.0, 4.0, 1.0]), 5.0);

    let mut world = new_world();
    floor(&mut world, 63);
    add_player(&mut world, 5, v(0.5, 64.0, 0.5));
    add_player(&mut world, 6, v(2.5, 64.0, 0.5));
    add_player(&mut world, 7, v(0.5, 64.0, 5.5));
    let id = throw(
        &mut world,
        "minecraft:splash_potion",
        v(0.5, 66.5, 0.5),
        v(0.0, -0.3, 0.0),
        None,
    );
    set_stack(
        &mut world,
        id,
        potion_stack("minecraft:splash_potion", "minecraft:swiftness"),
    );
    let mut port = recording(&world);
    let (events, _) = run_until_gone(&mut world, &mut port, id, 20);
    let speed = effect_id("minecraft:speed");
    let applied: Vec<(i32, i32)> = port
        .log
        .iter()
        .filter_map(|(call, _)| match call {
            Call::Apply(player, PlayerChange::AddEffect { effect, source }) => {
                assert_eq!(effect.effect, speed);
                assert_eq!(*source, Some(crate::entity::EntityRef::Stored(id)));
                Some((*player, effect.duration))
            }
            _ => None,
        })
        .collect();
    assert_eq!(applied[0], (5, 3600), "a direct hit: scale 1");
    let (player, duration) = applied[1];
    assert_eq!(player, 6);
    assert!(duration < 3600 && duration > 20, "{duration}");
    // 7 is 5 blocks away sideways: out of the potion's box inflated by 4.
    assert!(!applied.iter().any(|(p, _)| *p == 7));
    assert_eq!(level_events(&events)[0].0, 2002);

    // Instant harm on a direct hit: 6 at scale 1.
    let mut world = new_world();
    floor(&mut world, 63);
    add_player(&mut world, 5, v(0.5, 64.0, 0.5));
    let id = throw(
        &mut world,
        "minecraft:splash_potion",
        v(0.5, 66.5, 0.5),
        v(0.0, -0.3, 0.0),
        None,
    );
    set_stack(
        &mut world,
        id,
        potion_stack("minecraft:splash_potion", "minecraft:harming"),
    );
    let mut port = recording(&world);
    run_until_gone(&mut world, &mut port, id, 20);
    let instant: Vec<&Call> = port.log.iter().map(|(call, _)| call).collect();
    let [
        Call::Apply(
            5,
            PlayerChange::InstantEffect {
                effect,
                amplifier,
                scale,
                ..
            },
        ),
    ] = instant.as_slice()
    else {
        panic!("{instant:?}");
    };
    assert_eq!(
        (*effect, *amplifier, *scale),
        (effect_id("minecraft:instant_damage"), 0, 1.0)
    );
    assert_eq!(port.inner.get(5).unwrap().state.health, 14.0);
}

/// Water on the stone floor below a fire at (1, 64, 0): the fire on the hit face is
/// destroyed, the face block's side neighbours are doused (fire, candle, campfire), blocks
/// farther away are left alone.
fn water_scene() -> MemoryWorld {
    let mut world = new_world();
    floor(&mut world, 63);
    let fire = default_state("minecraft:fire").unwrap();
    let candle = with_bool(default_state("minecraft:candle").unwrap(), "lit", true);
    let campfire = with_bool(default_state("minecraft:campfire").unwrap(), "lit", true);
    world.put(BlockPos::new(1, 64, 0), fire);
    world.put(BlockPos::new(0, 64, 0), candle);
    world.put(BlockPos::new(2, 64, 0), campfire);
    world.put(BlockPos::new(1, 64, 1), fire);
    world.put(BlockPos::new(3, 64, 0), fire);
    world.put(BlockPos::new(1, 64, -2), candle);
    world
}

/// B24: water's dousing on the face block, the hit block and the face block's four sides.
#[test]
fn water_splash_douses_face_and_neighbours() {
    let mut world = water_scene();
    let id = throw(
        &mut world,
        "minecraft:splash_potion",
        v(1.5, 66.0, 0.5),
        v(0.0, -0.5, 0.0),
        None,
    );
    set_stack(
        &mut world,
        id,
        potion_stack("minecraft:splash_potion", "minecraft:water"),
    );
    let mut port = recording(&world);
    run_until_gone(&mut world, &mut port, id, 20);
    let air =
        |w: &MemoryWorld, x, y, z| plank_data::blocks::is_air(w.state(BlockPos::new(x, y, z)));
    assert!(air(&world, 1, 64, 0), "the face block's fire");
    assert!(air(&world, 1, 64, 1), "a side neighbour's fire");
    assert!(
        !get_bool(world.state(BlockPos::new(0, 64, 0)), "lit"),
        "the candle"
    );
    assert!(
        !get_bool(world.state(BlockPos::new(2, 64, 0)), "lit"),
        "the campfire"
    );
    assert!(!air(&world, 3, 64, 0), "two blocks away: untouched");
    assert!(get_bool(world.state(BlockPos::new(1, 64, -2)), "lit"));
    assert_eq!(
        world.state(BlockPos::new(1, 63, 0)),
        default_state("minecraft:stone").unwrap()
    );
    let douse = world.context().events.drain().any(|event| {
        matches!(event, crate::world::events::WorldEvent::LevelEvent { event: 1009, pos, .. } if pos == BlockPos::new(2, 64, 0))
    });
    assert!(douse, "level event 1009 at the campfire");
}

/// B24: burning players within 4 blocks (by position) are put out with
/// `entity.generic.extinguish_fire`; farther or unlit players are not.
#[test]
fn water_splash_extinguishes_players() {
    let mut world = new_world();
    floor(&mut world, 63);
    add_player(&mut world, 5, v(2.5, 64.0, 0.5));
    add_player(&mut world, 6, v(-3.5, 64.0, 2.5));
    add_player(&mut world, 7, v(0.5, 64.0, -2.5));
    for id in [5, 6] {
        world.living_mut(id).unwrap().fire_ticks = 100;
    }
    let id = throw(
        &mut world,
        "minecraft:splash_potion",
        v(0.5, 65.0, 0.5),
        v(0.0, -0.5, 0.0),
        None,
    );
    set_stack(
        &mut world,
        id,
        potion_stack("minecraft:splash_potion", "minecraft:water"),
    );
    let mut port = recording(&world);
    let (events, _) = run_until_gone(&mut world, &mut port, id, 20);
    assert_eq!(port.inner.get(5).unwrap().state.fire_ticks, 0);
    assert!(
        port.inner.get(6).unwrap().state.fire_ticks > 0,
        "4.5 blocks away"
    );
    let extinguished: Vec<i32> = port
        .log
        .iter()
        .filter_map(|(call, _)| match call {
            Call::Apply(player, PlayerChange::Extinguish) => Some(*player),
            _ => None,
        })
        .collect();
    assert_eq!(extinguished, [5]);
    let EntityEvent::Sound {
        sound, pos, volume, ..
    } = &events[0]
    else {
        panic!("{events:?}");
    };
    assert_eq!(
        sound_name(*sound),
        "minecraft:entity.generic.extinguish_fire"
    );
    assert_eq!((*pos, *volume), (v(2.5, 64.0, 0.5), 0.7));
}

/// B24 (X1 S11): the extinguish sound, 2002 with water's colour, 1053, the removal; the fire's
/// air written in the same tick (sent at the next broadcast).
#[test]
fn paper_splash_order_s11() {
    let mut world = water_scene();
    add_player(&mut world, 5, v(2.5, 64.0, 2.5));
    world.living_mut(5).unwrap().fire_ticks = 100;
    let id = throw(
        &mut world,
        "minecraft:splash_potion",
        v(1.5, 66.0, 0.5),
        v(0.0, -0.5, 0.0),
        None,
    );
    set_stack(
        &mut world,
        id,
        potion_stack("minecraft:splash_potion", "minecraft:water"),
    );
    let mut port = recording(&world);
    let (events, _) = run_until_gone(&mut world, &mut port, id, 20);
    let kinds: Vec<String> = events
        .iter()
        .map(|event| match event {
            EntityEvent::Sound { sound, .. } => sound_name(*sound),
            EntityEvent::LevelEvent { event, data, .. } => format!("level {event} {data}"),
            EntityEvent::Removed { id: removed, .. } if *removed == id => "remove".to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "minecraft:entity.generic.extinguish_fire",
            "level 2002 -13083194",
            "level 1053 0",
            "remove"
        ]
    );
    assert!(world.changed().contains(&BlockPos::new(1, 64, 0)));
    let (_, queued) = port.log[0];
    assert_eq!(queued, 1, "the sound is queued before the fire is cleared");
}

// =============================================================================================
// Lingering potions (B25)
// =============================================================================================

/// B25 (X1 S11): a lingering potion with effects: the cloud at the hit, then 2002 with its
/// colour, 1053 and the removal (Paper's order; owner the thrower, radius 3, on use −0.5, per
/// tick −3/600, duration 600, wait 10, reapplication 20, the potion's contents and duration
/// scale).
#[test]
fn lingering_cloud_params_s11() {
    let mut world = new_world();
    floor(&mut world, 63);
    add_player(&mut world, 5, v(-2.5, 64.0, -2.5));
    let id = throw(
        &mut world,
        "minecraft:lingering_potion",
        v(1.5, 65.0, 0.5),
        v(0.0, -0.5, 0.0),
        Some(5),
    );
    let stack = potion_stack("minecraft:lingering_potion", "minecraft:strength");
    set_stack(&mut world, id, stack.clone());
    let mut port = recording(&world);
    let (events, _) = run_until_gone(&mut world, &mut port, id, 20);
    assert_eq!(level_events(&events), [(2002, -14_592), (1053, 0)]);
    let removed = index_of(
        &events,
        |e| matches!(e, EntityEvent::Removed { id: i, .. } if *i == id),
    );
    let spawned = index_of(&events, |e| matches!(e, EntityEvent::Spawned { .. }));
    assert!(spawned < removed);
    let EntityEvent::Spawned { id: cloud_id } = events[spawned] else {
        unreachable!();
    };
    let entity = world.context_ref().entities.get(cloud_id).unwrap();
    let EntityKind::AreaEffectCloud(cloud) = &entity.kind else {
        panic!("a cloud");
    };
    assert_eq!(entity.base.pos.x, 1.5);
    assert!((entity.base.pos.y - 64.0).abs() < 1e-9);
    assert_eq!(entity.base.width, 6.0);
    assert_eq!(cloud.owner, Some(5));
    assert_eq!(
        (cloud.radius, cloud.radius_on_use, cloud.radius_per_tick),
        (3.0, -0.5, -3.0_f32 / 600.0)
    );
    assert_eq!(
        (cloud.duration, cloud.wait_time, cloud.reapplication_delay),
        (600, 10, 20)
    );
    assert_eq!(
        cloud.potion_duration_scale,
        potion::duration_scale_of(&stack)
    );
    assert_eq!(cloud.potion_duration_scale, 0.25);
    assert_eq!(cloud.contents(), potion::contents_of(&stack));
}

/// B25 (Paper): a lingering potion without effects (water) splashes but makes no cloud.
#[test]
fn effectless_lingering_no_cloud() {
    let mut world = new_world();
    floor(&mut world, 63);
    let id = throw(
        &mut world,
        "minecraft:lingering_potion",
        v(0.5, 65.0, 0.5),
        v(0.0, -0.5, 0.0),
        None,
    );
    set_stack(
        &mut world,
        id,
        potion_stack("minecraft:lingering_potion", "minecraft:water"),
    );
    let mut port = recording(&world);
    let (events, _) = run_until_gone(&mut world, &mut port, id, 20);
    assert_eq!(level_events(&events), [(2002, -13_083_194), (1053, 0)]);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EntityEvent::Spawned { .. }))
    );
    assert!(world.context_ref().entities.is_empty());
}

// =============================================================================================
// Ice ball (26.4)
// =============================================================================================

/// Its damage is `ceil(clamp(|motion| × 1.3, 0, i32::MAX))`: 1 at speed 0.5, 2 at speed 1.
#[test]
fn ice_ball_damage_follows_its_speed() {
    let mut world = MemoryWorld::new();
    let id = throw(
        &mut world,
        "minecraft:ice_ball",
        Vec3::ZERO,
        Vec3::new(0.5, 0.0, 0.0),
        None,
    );
    let target = crate::entity::EntityRef::Stored(999);
    assert_eq!(thrown_amount(&world, id, target), 1.0);
    world.context().entities.get_mut(id).unwrap().base.motion = Vec3::new(1.0, 0.0, 0.0);
    assert_eq!(thrown_amount(&world, id, target), 2.0);
    world.context().entities.get_mut(id).unwrap().base.motion = Vec3::ZERO;
    assert_eq!(thrown_amount(&world, id, target), 0.0);
}

/// The hit broadcasts entity event 3 and discards the ball.
#[test]
fn ice_ball_breaks_and_discards() {
    let mut world = MemoryWorld::new();
    let id = throw(
        &mut world,
        "minecraft:ice_ball",
        Vec3::ZERO,
        Vec3::new(0.5, 0.0, 0.0),
        None,
    );
    ice_ball_hit(
        &mut world,
        id,
        &super::super::hit::MoveHit::Entity(super::super::hit::EntityHit {
            entity: crate::entity::EntityRef::Stored(999),
            location: Vec3::ZERO,
        }),
    );
    assert!(!alive(&world, id));
    let events = world.context().events.entities.take();
    assert!(events.iter().any(|event| matches!(
        event,
        EntityEvent::EntityEvent { id: event_id, event: 3 } if *event_id == id
    )));
}

/// A snowball on a blaze deals 3 in both versions, but it carries its weapon only in 26.4
/// (the post-attack effects of a ball projectile are 26.4-only).
#[test]
fn snowball_on_blaze_carries_its_weapon_only_in_26_4() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let id = throw(
                &mut world,
                "minecraft:snowball",
                Vec3::ZERO,
                Vec3::new(0.5, 0.0, 0.0),
                None,
            );
            let blaze = world.add_mob("minecraft:blaze", Vec3::new(2.0, 0.0, 0.0));
            assert_eq!(
                thrown_amount(&world, id, crate::entity::EntityRef::Stored(blaze)),
                3.0
            );
            let weapon = weapon_of(world.context_ref().entities.get(id).unwrap());
            assert_eq!(weapon.is_empty(), version == plank_data::GameVersion::V26_3);
        });
    }
}

/// 26.4: a splash potion of freezing skips an immune mob (a zombie) and affects a cow.
#[test]
fn splash_freezing_skips_immune_mobs_in_26_4() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut world = new_world();
        floor(&mut world, 63);
        let zombie = world.add_mob("minecraft:zombie", v(0.5, 64.0, 0.5));
        let cow = world.add_mob("minecraft:cow", v(1.5, 64.0, 0.5));
        let id = throw(
            &mut world,
            "minecraft:splash_potion",
            v(0.5, 65.0, 0.5),
            v(0.0, -0.5, 0.0),
            None,
        );
        set_stack(
            &mut world,
            id,
            potion_stack("minecraft:splash_potion", "minecraft:freezing"),
        );
        let mut port = recording(&world);
        run_until_gone(&mut world, &mut port, id, 20);
        let freezing = effect_id("minecraft:freezing");
        let has = |world: &MemoryWorld, id: i32| match &world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .kind
        {
            EntityKind::Mob(mob) => mob.living.effects.has(freezing),
            _ => panic!("not a mob"),
        };
        assert!(!has(&world, zombie), "a zombie is immune to freezing");
        assert!(has(&world, cow), "a cow takes it");
    });
}

/// The ice ball's break sound is at the hit location, not at the entity.
#[test]
fn ice_ball_break_sound_is_at_the_hit_location() {
    use super::super::hit::{EntityHit, MoveHit};

    let mut world = MemoryWorld::new();
    let id = throw(
        &mut world,
        "minecraft:ice_ball",
        Vec3::ZERO,
        Vec3::new(0.5, 0.0, 0.0),
        None,
    );
    let hit = MoveHit::Entity(EntityHit {
        entity: crate::entity::EntityRef::Stored(999),
        location: Vec3::new(1.5, 2.5, 3.5),
    });
    ice_ball_hit(&mut world, id, &hit);
    let sound = world
        .context()
        .events
        .drain()
        .find_map(|event| match event {
            crate::world::events::WorldEvent::Sound { pos, .. } => Some(pos),
            _ => None,
        })
        .expect("the break sound");
    assert_eq!(
        sound,
        [hit.location().x, hit.location().y, hit.location().z]
    );
}

// =============================================================================================
// Making room for a hatchling
// =============================================================================================

/// A hatchling first takes a place that fits its whole box (moved down by half its height),
/// falls back to a flat box at its feet, and is refused when even that has no room.
#[test]
fn a_hatchling_takes_a_full_place_before_a_flat_one() {
    let height = f64::from(0.9_f32);
    let at = Vec3::new(0.5, 64.0, 0.5);
    let fudge = |world: &MemoryWorld| {
        let mut chick = crate::entity::mob::spawn::create(
            &mut MemoryWorld::new(),
            types::type_id("minecraft:chicken").unwrap(),
            at,
        );
        chick.base.width = 0.4;
        chick.base.height = 0.9;
        let found = super::fudge_from_zero_size(world, &mut chick);
        (found, chick.base.pos)
    };

    let open = MemoryWorld::new();
    assert_eq!(
        fudge(&open),
        (true, Vec3::new(0.5, 64.0 - height / 2.0, 0.5))
    );

    let mut low = MemoryWorld::new();
    let slab = default_state("minecraft:stone_slab").unwrap();
    let top = crate::blocks::families::state::with(slab, "type", "top");
    for x in -1..=1 {
        for z in -1..=1 {
            low.put(
                BlockPos::new(x, 63, z),
                default_state("minecraft:stone").unwrap(),
            );
            low.put(BlockPos::new(x, 64, z), top);
        }
    }
    let (found, pos) = fudge(&low);
    assert!(found);
    assert!((64.0..64.000_01).contains(&pos.y), "{pos:?}");

    let mut shut = MemoryWorld::new();
    for x in -1..=1 {
        for y in 62..=65 {
            for z in -1..=1 {
                shut.put(
                    BlockPos::new(x, y, z),
                    default_state("minecraft:stone").unwrap(),
                );
            }
        }
    }
    assert_eq!(fudge(&shut), (false, at));
}
