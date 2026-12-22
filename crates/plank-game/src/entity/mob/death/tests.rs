//! LT's death suite (design D7): the pitch draws, the hook's cancel and change, the outbox
//! order (orbs, then entity event 3), the dying pose, and `tickDeath`'s event 60 at 20.

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::mob::spawn;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{EntityDeathChange, HookId};
use crate::util::java_random::JavaRandom;
use crate::world::events::SoundSource;
use crate::world::memory::MemoryWorld;

fn cow(world: &mut MemoryWorld) -> i32 {
    let type_id = crate::entity::types::type_id("minecraft:cow").unwrap();
    let mut entity = spawn::create(world, type_id, Vec3::new(0.5, 64.0, 0.5));
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.living.health = 0.0;
    }
    crate::entity::add_fresh_entity(world, entity)
}

fn record(world: &MemoryWorld, id: i32) -> &super::super::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn hooked() -> (MemoryWorld, Arc<RecordingHooks>) {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    (world, hooks)
}

fn source() -> DamageSource {
    DamageSource::of("minecraft:generic")
}

/// Step 3 draws the death sound's pitch (two floats); steps 5 and 7 mark the mob dead, play
/// the sound and queue entity event 3 with the dying pose.
#[test]
fn death_draws_the_pitch_and_queues_event_3() {
    let mut world = MemoryWorld::new();
    let id = cow(&mut world);
    let _ = world.context().events.entities.take();
    // No loot: the cow's beef and leather would be spawned after the pitch (step 6), each
    // item entity drawing its UUID and motion from the entity random.
    world.context().rules.mob_drops = false;
    world.context().entity_random.set_seed(11);
    die(&mut world, id, &source());
    let mut reference = JavaRandom::new(11);
    reference.next_float();
    reference.next_float();
    assert_eq!(
        world.context().entity_random.next_long(),
        reference.next_long()
    );
    assert!(record(&world, id).living.dead);
    let events = world.context_ref().events.entities.events();
    let sound = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Sound { .. }))
        .unwrap();
    let death = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EntityEvent::EntityEvent {
                    event: DEATH_EVENT,
                    ..
                }
            )
        })
        .unwrap();
    assert!(sound < death);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    let pose = crate::entity::data::index(base.type_id, "DATA_POSE").unwrap();
    assert_eq!(base.data.get(pose), Some(&DataValue::Int(POSE_DYING)));
    // A second death does nothing.
    let before = world.context_ref().events.entities.events().len();
    die(&mut world, id, &source());
    assert_eq!(world.context_ref().events.entities.events().len(), before);
}

/// A mob hurt or killed by Thorns plays the thorns sound right after its own sound, as a
/// hostile sound at its position; a silent mob plays it too when it is hurt
/// (`playSecondaryHurtSound`), but not when it dies (Paper's death event).
#[test]
fn thorns_plays_its_second_sound_on_a_mob() {
    let thorns = crate::entity::mob::sounds::sound_id("minecraft:enchant.thorns.hit").unwrap();
    let played = |kind: &str, silent, amount| -> Vec<bool> {
        let mut world = MemoryWorld::new();
        let id = cow(&mut world);
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.silent = silent;
        if let EntityKind::Mob(mob) = &mut entity.kind {
            mob.living.health = 10.0;
        }
        let _ = world.context().events.entities.take();
        let source = DamageSource::of(kind);
        let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, amount);
        assert!(outcome.hurt);
        let events = world.context_ref().events.entities.events();
        events
            .iter()
            .filter_map(|event| match event {
                EntityEvent::Sound {
                    sound,
                    source,
                    pos,
                    volume,
                    pitch,
                    except,
                } => Some(
                    *sound == thorns
                        && *source == SoundSource::Hostile
                        && *pos == Vec3::new(0.5, 64.0, 0.5)
                        && (*volume, *pitch, *except) == (1.0, 1.0, None),
                ),
                _ => None,
            })
            .collect()
    };
    // Each sound of the cow: is it the thorns sound?
    let seen = [
        played("minecraft:thorns", false, 1.0),
        played("minecraft:thorns", false, 30.0),
        played("minecraft:thorns", true, 1.0),
        played("minecraft:thorns", true, 30.0),
        played("minecraft:cactus", false, 1.0),
    ];
    assert_eq!(
        seen,
        [
            vec![false, true],
            vec![false, true],
            vec![true],
            vec![],
            vec![false]
        ],
        "hurt, killed, hurt while silent, killed while silent, hurt by a cactus"
    );
}

/// Design D7 step 6: the experience orb is queued before entity event 3 (and before the
/// items); a hook's change sets the experience and silences the sound.
#[test]
fn the_hook_changes_the_experience_and_the_orb_comes_first() {
    let (mut world, hooks) = hooked();
    let id = cow(&mut world);
    let _ = world.context().events.entities.take();
    hooks.answer(
        HookId::EntityDeath,
        Answer::EntityDeath(EntityDeathChange {
            experience: 5,
            keep: Vec::new(),
            play_sound: false,
        }),
    );
    die(&mut world, id, &source());
    assert_eq!(hooks.calls_of(HookId::EntityDeath).len(), 1);
    let events = world.context_ref().events.entities.events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EntityEvent::Sound { .. }))
    );
    let orb = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Spawned { .. }))
        .unwrap();
    let death = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EntityEvent::EntityEvent {
                    event: DEATH_EVENT,
                    ..
                }
            )
        })
        .unwrap();
    assert!(orb < death);
    assert!(world.context_ref().events.observed.iter().any(|o| matches!(
        o,
        Observed::EntityDied { entity, .. } if *entity == id
    )));
}

/// Paper's kill credit (`awardKillScore`) is queued before the death drops: the player's kill
/// statistic and `player_killed_entity` trigger run before the orbs, items and entity event 3.
#[test]
fn player_kill_credit_comes_before_the_drops() {
    let (mut world, hooks) = hooked();
    let id = cow(&mut world);
    let _ = world.context().events.entities.take();
    hooks.answer(
        HookId::EntityDeath,
        Answer::EntityDeath(EntityDeathChange {
            experience: 5,
            keep: Vec::new(),
            play_sound: false,
        }),
    );
    let source = DamageSource {
        kind: "minecraft:fireball".to_owned(),
        direct: Some(crate::entity::EntityRef::Stored(99)),
        causing: Some(crate::entity::EntityRef::Player(7)),
        position: None,
    };
    die(&mut world, id, &source);
    let events = world.context_ref().events.entities.events();
    let credit = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EntityEvent::PlayerKilledEntity {
                    player: 7,
                    entity_type,
                    source,
                    ..
                } if entity_type == "minecraft:cow" && source.kind == "minecraft:fireball"
            )
        })
        .unwrap();
    let orb = events
        .iter()
        .position(|e| matches!(e, EntityEvent::Spawned { .. }))
        .unwrap();
    let death = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EntityEvent::EntityEvent {
                    event: DEATH_EVENT,
                    ..
                }
            )
        })
        .unwrap();
    assert!(credit < orb, "kill credit before the orbs");
    assert!(orb < death, "orbs before the dying entity event");
}

/// A cancelled death revives the mob at full health with nothing queued.
#[test]
fn a_cancelled_death_revives() {
    let (mut world, hooks) = hooked();
    let id = cow(&mut world);
    let _ = world.context().events.entities.take();
    hooks.answer(HookId::EntityDeath, Answer::Cancel);
    die(&mut world, id, &source());
    let mob = record(&world, id);
    assert!(!mob.living.dead);
    assert_eq!(mob.living.health, 10.0);
    assert!(
        !world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|e| matches!(
                e,
                EntityEvent::EntityEvent { .. } | EntityEvent::Spawned { .. }
            ))
    );
}

/// `tickDeath`: event 60 and the removal when the death time reaches 20.
#[test]
fn tick_death_removes_at_20() {
    let mut world = MemoryWorld::new();
    let id = cow(&mut world);
    die(&mut world, id, &source());
    let _ = world.context().events.entities.take();
    for _ in 0..19 {
        assert!(!tick_death(&mut world, id));
    }
    assert!(world.context_ref().events.entities.is_empty());
    assert!(tick_death(&mut world, id));
    assert!(world.context_ref().entities.get(id).is_none());
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|e| matches!(
                e,
                EntityEvent::EntityEvent { event: POOF_EVENT, id: who } if *who == id
            ))
    );
}

/// `spawnAtLocation`: the item's id, then its UUID (two longs), yaw and motion (two doubles)
/// from the entity random.
#[test]
fn spawn_at_location_draws_like_the_item_constructor() {
    let mut world = MemoryWorld::new();
    world.context().entity_random.set_seed(5);
    let stack = ItemStack::of(plank_items::ItemId::from_name("minecraft:beef").unwrap(), 1);
    let id = spawn_at_location(&mut world, [0.5, 64.0, 0.5], stack).unwrap();
    let mut reference = JavaRandom::new(5);
    let uuid = insecure_uuid(&mut reference);
    let _yaw = item::constructor_yaw(&mut reference);
    let motion = item::default_motion(&mut reference);
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!(base.uuid, uuid);
    assert_eq!(base.motion.x, motion[0]);
    assert_eq!(base.motion.z, motion[2]);
}

/// Paper's death event creates the maximum-health instance of a mob without one: it is dirty
/// for the next tracker pass; an instance that exists already is not sent again.
#[test]
fn a_death_creates_the_max_health_instance() {
    for exists in [false, true] {
        let mut world = MemoryWorld::new();
        let id = cow(&mut world);
        let attributes = |world: &mut MemoryWorld, touch: bool| {
            let entity = world.context().entities.get_mut(id).unwrap();
            let EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("a mob")
            };
            if touch {
                mob.living.attributes.touch("minecraft:max_health");
            }
            mob.living.attributes.take_dirty()
        };
        attributes(&mut world, exists);
        die(&mut world, id, &source());
        let synced = attributes(&mut world, false);
        assert_eq!(synced.contains(&"minecraft:max_health".to_owned()), !exists);
    }
}

/// What a wither kill left: a rose in the victim's block, or rose items (their pickup delay).
fn roses(world: &MemoryWorld, at: BlockPos) -> (bool, Vec<i32>) {
    let rose = plank_data::blocks::default_state("minecraft:wither_rose").unwrap();
    let items = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) if item.stack().item().name() == "minecraft:wither_rose" => {
                Some(item.pickup_delay)
            }
            _ => None,
        })
        .collect();
    (world.state(at) == rose, items)
}

/// A wither's kill grows a rose where the mob died, or drops one; a player's recent hit
/// takes the credit away.
#[test]
fn a_wither_kill_leaves_a_wither_rose() {
    let at = BlockPos::new(8, 64, 8);
    let none = Vec::new();
    for (ground, griefing, player_hit, by_wither, expected) in [
        (
            "minecraft:grass_block",
            true,
            false,
            true,
            (true, none.clone()),
        ),
        (
            "minecraft:netherrack",
            true,
            false,
            true,
            (true, none.clone()),
        ),
        ("minecraft:stone", true, false, true, (false, vec![0])),
        (
            "minecraft:grass_block",
            false,
            false,
            true,
            (false, vec![0]),
        ),
        (
            "minecraft:grass_block",
            true,
            true,
            true,
            (false, none.clone()),
        ),
        (
            "minecraft:grass_block",
            true,
            false,
            false,
            (false, none.clone()),
        ),
    ] {
        let mut world = MemoryWorld::new();
        world.put(
            BlockPos::new(8, 63, 8),
            plank_data::blocks::default_state(ground).unwrap(),
        );
        world.context().rules.mob_griefing = griefing;
        world.context().rules.mob_drops = false;
        world.add_player(crate::world::PlayerFacts::standing(
            7,
            Vec3::new(10.5, 64.0, 8.5),
        ));
        let cow = world.add_mob("minecraft:cow", Vec3::new(8.5, 64.0, 8.5));
        let killer = if by_wither {
            "minecraft:wither"
        } else {
            "minecraft:zombie"
        };
        let killer = world.add_mob(killer, Vec3::new(4.5, 64.0, 4.5));
        let by = |causing| DamageSource {
            kind: "minecraft:mob_attack".to_owned(),
            direct: Some(causing),
            causing: Some(causing),
            position: None,
        };
        if player_hit {
            let source = by(crate::entity::EntityRef::Player(7));
            crate::entity::mob::living::hurt_stored(&mut world, cow, &source, 1.0);
            world
                .context()
                .entities
                .get_mut(cow)
                .unwrap()
                .base
                .invulnerable_time = 0;
        }
        let source = by(crate::entity::EntityRef::Stored(killer));
        let outcome = crate::entity::mob::living::hurt_stored(&mut world, cow, &source, 100.0);
        assert!(outcome.hurt);
        assert!(record(&world, cow).living.dead);
        assert_eq!(
            roses(&world, at),
            expected,
            "{ground} griefing {griefing} player {player_hit} wither {by_wither}"
        );
    }
}
