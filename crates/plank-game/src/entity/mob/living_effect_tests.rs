//! The functions below `/effect`: give and clear effects on a stored mob.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_types::{BlockPos, Vec3};

use super::{clear_all_effects, clear_effect, give_effect};
use crate::entity::mob::spawn;
use crate::entity::{EntityKind, add_fresh_entity};
use crate::living::effects::MobEffectInstance;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world
}

fn add_mob(world: &mut MemoryWorld, name: &str) -> i32 {
    let type_id = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
    let mut entity = spawn::create(world, type_id, Vec3::new(0.5, 64.0, 0.5));
    spawn::sync_data(&mut entity);
    add_fresh_entity(world, entity)
}

fn box_of(world: &MemoryWorld, id: i32) -> (f32, f32) {
    let entity = world.context_ref().entities.get(id).unwrap();
    (entity.base.width, entity.base.height)
}

fn has_effect(world: &MemoryWorld, id: i32, name: &str) -> bool {
    let effect = u32::from(plank_data::effects::mob_effect_id(name).unwrap());
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.effects.has(effect),
        _ => unreachable!(),
    }
}

#[test]
fn the_effect_command_functions_give_and_clear_on_mobs_with_immunity() {
    let effect = |name: &str| u32::from(plank_data::effects::mob_effect_id(name).unwrap());
    let mut world = world();
    let zombie = add_mob(&mut world, "zombie");
    let cow = add_mob(&mut world, "cow");
    let poison = MobEffectInstance::new(effect("minecraft:poison"), 200, 0);
    // The undead refuse poison: nothing is added, and the answer is false.
    assert!(!give_effect(&mut world, zombie, poison.clone()));
    assert!(!has_effect(&world, zombie, "minecraft:poison"));
    assert!(give_effect(&mut world, cow, poison.clone()));
    assert!(has_effect(&world, cow, "minecraft:poison"));
    // The same effect again changes nothing: false.
    assert!(!give_effect(&mut world, cow, poison));
    assert!(give_effect(
        &mut world,
        zombie,
        MobEffectInstance::new(effect("minecraft:speed"), 200, 0)
    ));
    // Clearing: one effect, an absent one, then all.
    assert!(clear_effect(&mut world, cow, effect("minecraft:poison")));
    assert!(!clear_effect(&mut world, cow, effect("minecraft:poison")));
    assert!(clear_all_effects(&mut world, zombie));
    assert!(!clear_all_effects(&mut world, zombie));
    // Not a mob.
    assert!(!clear_all_effects(&mut world, 9999));
}

/// A scale change from an attribute modifier (the generic `onAttributeUpdated` path effects
/// use) refreshes the box at once, before any tick.
#[test]
fn a_scale_change_refreshes_the_box_at_once() {
    let mut world = world();
    let pig = add_mob(&mut world, "pig");
    assert_eq!(box_of(&world, pig), (0.9, 0.9));
    super::with_living(&mut world, pig, |state, ctx| {
        state.attributes.set_base("minecraft:scale", 2.0);
        crate::living::effects::refresh_dirty_attributes(state, ctx);
    });
    assert_eq!(box_of(&world, pig), (1.8, 1.8));
}

/// A level-played inline sound reaches a silent mob (like `LevelSound`), an entity-played
/// one does not; both keep the event's source and position.
#[test]
fn inline_sounds_follow_the_registry_silent_rule() {
    use crate::entity::events::EntityEvent;
    use crate::living::LivingEvent;
    use crate::world::events::{DirectSound, SoundSource};

    let mut world = world();
    let zombie = add_mob(&mut world, "zombie");
    let _ = world.context().events.entities.take();
    world
        .context()
        .entities
        .get_mut(zombie)
        .unwrap()
        .base
        .silent = true;
    let sound = DirectSound {
        location: plank_types::Identifier::parse("plank:custom.eat").unwrap(),
        fixed_range: Some(4.0),
    };
    let at = Vec3::new(1.5, 64.0, 2.5);
    let event = |level_played| LivingEvent::DirectSound {
        sound: sound.clone(),
        source: SoundSource::Neutral,
        pos: at,
        volume: 1.0,
        pitch: 1.0,
        except_self: false,
        level_played,
    };
    super::dispatch(&mut world, zombie, vec![event(true)], false);
    let events = world.context().events.entities.take();
    let [
        EntityEvent::DirectSound {
            sound: played,
            source,
            pos,
            ..
        },
    ] = events.as_slice()
    else {
        panic!("a level-played sound ignores silence: {events:?}");
    };
    assert_eq!(played.location, sound.location);
    assert_eq!((*source, *pos), (SoundSource::Neutral, at));
    super::dispatch(&mut world, zombie, vec![event(false)], false);
    assert!(
        world.context().events.entities.take().is_empty(),
        "an entity-played sound respects silence"
    );
}
