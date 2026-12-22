//! Game events posted by hives, candles and the mobs that change blocks.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_items::ItemStack;
use plank_items::components::potion::PotionContents;
use plank_items::registry::Ref;
use plank_items::{ComponentType, ComponentValue, ItemId};
use plank_nbt::Compound;
use plank_types::{BlockPos, GameMode, Vec3};

use crate::block_entity::beehive::{
    BeeReleaseStatus, Occupant, add_occupant, empty_all_living, ticker,
};
use crate::block_entity::{LiveState, with_live};
use crate::blocks::sign::SignEditors;
use crate::entity::ai::brain::behaviors::frog::TryLaySpawnOnFluidNearLand;
use crate::entity::ai::brain::behaviors::villager::VillagerBehavior;
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::kinds::villager;
use crate::entity::mob::kinds::villager::data::profession_id;
use crate::entity::projectile::{Projectile, ProjectileKind, get_mut};
use crate::entity::{Entity, EntityBase, EntityKind, EntityRef, add_fresh_entity, types};
use crate::hooks::recording::{Answer, Call, RecordingHooks};
use crate::hooks::{HookId, SpawnReason};
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{ContainerUse, UseContext};
use crate::loot::random::LegacyRandom;
use crate::redstone::interact::testing::{p, s, sw};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, SourceFlags, block_center};
use crate::world::memory::{GameEventPost, MemoryWorld};
use crate::world::{BlockWorld, Direction, PlayerFacts};

const PLAYER: i32 = 7;

/// A world that records the events posted around the origin.
fn listening() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.listen(p(3, 64, 3), 16);
    world
}

/// The origins and contexts of the `event` posts among `posts`.
fn of_event(posts: &[GameEventPost], event: GameEvent) -> Vec<(Vec3, GameEventContext)> {
    posts
        .iter()
        .filter(|post| post.event == event)
        .map(|post| (post.origin, post.context))
        .collect()
}

fn item(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(&format!("minecraft:{name}")).unwrap(), 1)
}

/// A click on the block at `pos` with `held` in the main hand by a player who is sneaking or
/// not.
fn click_hive(world: &mut MemoryWorld, pos: BlockPos, held: &mut ItemStack, sneaking: bool) {
    let who = Placer {
        entity_id: PLAYER,
        uuid: 0xAB,
        mode: GameMode::Survival,
        yaw: 0.0,
        pitch: 60.0,
        eyes: Vec3::new(0.5, 66.0, -1.5),
        feet: Vec3::new(0.5, 64.4, -1.5),
        secondary_use: sneaking,
        op_level: 0,
    };
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let containers: &mut ContainerUse<'_> = &mut no_containers;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: &who,
        signs: &mut signs,
        random: &mut random,
        containers,
        sequences: None,
        hotbar: None,
    };
    let hit = Hit {
        pos,
        face: Direction::Up,
        location: Vec3::new(0.5, 64.9, 0.5),
        inside: false,
    };
    let state = world.state(pos);
    crate::blocks::beehive::use_item_on(world, &mut context, Hand::Main, held, state, hit).unwrap();
}

/// A hive at `pos` holding one bee without AI, `nectar` or not, ready to leave.
fn hive_with_bee(world: &mut MemoryWorld, pos: BlockPos, honey: &str, nectar: bool) {
    world.set_block_default(
        pos,
        sw("beehive", &[("facing", "north"), ("honey_level", honey)]),
        UpdateFlags::ALL,
    );
    with_live(world, pos, |_, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            panic!("not a hive");
        };
        let mut data = Compound::new();
        data.insert("id", "minecraft:bee");
        data.insert("NoAI", true);
        data.insert("HasNectar", nectar);
        hive.stored.push(Occupant {
            entity_data: data,
            ticks_in_hive: 700,
            min_ticks_in_hive: 600,
            exit_tick_counter: 700,
        });
    })
    .unwrap();
}

/// The one bee of the level.
fn bee_of(world: &MemoryWorld) -> i32 {
    let bees: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| entity.base.type_id == types::type_id("minecraft:bee").unwrap())
        .map(Entity::id)
        .collect();
    assert_eq!(bees.len(), 1, "{bees:?}");
    bees[0]
}

#[test]
fn shearing_a_full_hive_posts_shear_before_the_bees_leave() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    hive_with_bee(&mut world, pos, "5", false);
    let mut held = item("shears");
    click_hive(&mut world, pos, &mut held, true);
    let posts = world.take_game_events();
    let sneaking = GameEventContext::of(EntityRef::Player(PLAYER)).with_flags(SourceFlags {
        stepping_carefully: true,
        ..SourceFlags::default()
    });
    assert_eq!(
        of_event(&posts, GameEvent::SHEAR),
        [(block_center(pos), sneaking)]
    );
    let order: Vec<GameEvent> = posts
        .iter()
        .map(|post| post.event)
        .filter(|event| [GameEvent::SHEAR, GameEvent::BLOCK_CHANGE].contains(event))
        .collect();
    assert_eq!(order, [GameEvent::SHEAR, GameEvent::BLOCK_CHANGE]);
}

#[test]
fn bottling_a_full_hive_posts_fluid_pickup() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    world.put(pos, sw("beehive", &[("honey_level", "5")]));
    let mut held = item("glass_bottle");
    click_hive(&mut world, pos, &mut held, false);
    let posts = world.take_game_events();
    assert_eq!(
        of_event(&posts, GameEvent::FLUID_PICKUP),
        [(
            block_center(pos),
            GameEventContext::of(EntityRef::Player(PLAYER))
        )]
    );
    assert!(of_event(&posts, GameEvent::SHEAR).is_empty());
}

#[test]
fn a_bee_entering_its_hive_posts_block_change() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    let nest = sw("bee_nest", &[("facing", "north"), ("honey_level", "2")]);
    world.set_block_default(pos, nest, UpdateFlags::ALL);
    let bee = world.add_mob("minecraft:bee", Vec3::new(0.5, 64.0, 1.5));
    add_occupant(&mut world, pos, bee);
    assert_eq!(
        of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE),
        [(
            block_center(pos),
            GameEventContext::of_entity_and_state(EntityRef::Stored(bee), nest)
        )]
    );
}

/// The released bee is the source and the state is the one after its honey.
#[test]
fn a_released_bee_posts_block_change_with_the_new_honey() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    hive_with_bee(&mut world, pos, "0", true);
    world.context().environment.day_time = 1000;
    ticker(&mut world, pos);
    let bee = bee_of(&world);
    let grown = world.state(pos);
    assert_ne!(
        grown,
        sw("beehive", &[("facing", "north"), ("honey_level", "0")])
    );
    assert_eq!(
        of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE),
        [(
            block_center(pos),
            GameEventContext::of_entity_and_state(EntityRef::Stored(bee), grown)
        )]
    );

    // At night the bee stays and nothing is posted.
    let mut world = listening();
    hive_with_bee(&mut world, pos, "0", false);
    world.context().environment.day_time = 18_000;
    ticker(&mut world, pos);
    assert!(of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE).is_empty());
}

/// The break of a fallen brushable block: at the centre of the falling entity's box, not of
/// a block, with that entity as the source.
#[test]
fn a_brushable_block_broken_by_its_fall_posts_block_destroy() {
    let mut world = listening();
    world.put(p(0, 60, 0), s("stone"));
    let sand = s("suspicious_sand");
    world.put(p(0, 64, 0), sand);
    let id = crate::blocks::falling::start_falling(&mut world, sand, p(0, 64, 0)).unwrap();
    world.take_game_events();
    for _ in 0..40 {
        world.step(1);
    }
    assert!(world.context_ref().entities.get(id).is_none());
    let posts = of_event(&world.take_game_events(), GameEvent::BLOCK_DESTROY);
    assert_eq!(posts.len(), 1, "{posts:?}");
    let (origin, context) = posts[0];
    assert_eq!((origin.x, origin.z), (0.5, 0.5));
    assert!((origin.y - 61.49).abs() < 1e-6, "{}", origin.y);
    assert_eq!(context, GameEventContext::of(EntityRef::Stored(id)));
}

/// A splash water bottle thrown down beside a lit candle and a lit campfire.
fn throw_water(world: &mut MemoryWorld, owner: Option<u128>) -> i32 {
    plank_mojang::testing::install_registries().expect("official server jar");
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    for x in -3..=3 {
        for z in -3..=3 {
            world.put(p(x, 63, z), s("stone"));
        }
    }
    world.put(p(0, 64, 0), sw("candle", &[("lit", "true")]));
    world.put(p(2, 64, 0), sw("campfire", &[("lit", "true")]));
    let name = "minecraft:splash_potion";
    let type_id = types::type_id(name).unwrap();
    let info = types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let mut base = EntityBase::new(
        id,
        0x7000,
        type_id,
        Vec3::new(1.5, 66.0, 0.5),
        info.width,
        info.height,
    );
    base.motion = Vec3::new(0.0, -0.5, 0.0);
    let mut projectile = Projectile::for_type(name).unwrap();
    projectile.common.owner = owner;
    add_fresh_entity(
        world,
        Entity {
            base,
            kind: EntityKind::Projectile(Box::new(projectile)),
        },
    );
    let mut water = item("splash_potion");
    water.set(
        ComponentType::POTION_CONTENTS,
        ComponentValue::PotionContents(std::sync::Arc::new(PotionContents {
            potion: Some(Ref::from_name("minecraft:water").unwrap()),
            ..PotionContents::default()
        })),
    );
    let ProjectileKind::SplashPotion(thrown) = &mut get_mut(world, id).unwrap().kind else {
        panic!("not a splash potion");
    };
    thrown.stack = water;
    for _ in 0..20 {
        world.step(1);
    }
    assert!(world.context_ref().entities.get(id).is_none());
    id
}

/// The fire a water splash puts out is destroyed by the potion.
#[test]
fn a_water_splash_destroying_fire_names_the_potion() {
    let mut world = listening();
    world.put(p(1, 64, 1), s("fire"));
    let potion = throw_water(&mut world, None);
    assert_eq!(world.state(p(1, 64, 1)), s("air"));
    assert_eq!(
        of_event(&world.take_game_events(), GameEvent::BLOCK_DESTROY)
            .iter()
            .map(|(_, context)| context.source)
            .collect::<Vec<_>>(),
        [Some(EntityRef::Stored(potion))]
    );
}

/// A refused release leaves the hive and its bee as they were, with nothing posted.
#[test]
fn a_refused_bee_release_changes_nothing() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    hive_with_bee(&mut world, pos, "0", true);
    let hooks = std::sync::Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntitySpawn, Answer::Cancel);
    world.context().hooks = hooks.clone();
    world.context().environment.day_time = 1000;
    let before = world.state(pos);
    world.take_game_events();
    ticker(&mut world, pos);
    let reasons: Vec<SpawnReason> = hooks
        .calls_of(HookId::EntitySpawn)
        .into_iter()
        .filter_map(|call| match call {
            Call::EntitySpawn(_, event) => Some(event.reason),
            _ => None,
        })
        .collect();
    assert_eq!(reasons, [SpawnReason::Beehive]);
    assert_eq!(world.state(pos), before);
    assert_eq!(world.context_ref().entities.iter().count(), 0);
    assert!(of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE).is_empty());
    with_live(&mut world, pos, |_, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            panic!("not a hive");
        };
        assert_eq!(hive.stored.len(), 1);
    })
    .unwrap();
}

/// The doused campfire is blamed on the thrower, the candle on nobody.
#[test]
fn a_water_splash_posts_block_change_for_candle_and_campfire() {
    let mut world = listening();
    let mut thrower = PlayerFacts::standing(5, Vec3::new(10.5, 64.0, 0.5));
    thrower.sneaking = true;
    world.add_player(thrower);
    throw_water(&mut world, Some(thrower.uuid));
    let sneaking = GameEventContext::of(EntityRef::Player(5)).with_flags(SourceFlags {
        stepping_carefully: true,
        ..SourceFlags::default()
    });
    assert_eq!(
        of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE),
        [
            (block_center(p(2, 64, 0)), sneaking),
            (block_center(p(0, 64, 0)), GameEventContext::default()),
        ]
    );

    let mut world = listening();
    throw_water(&mut world, None);
    assert_eq!(
        of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE),
        [
            (block_center(p(2, 64, 0)), GameEventContext::default()),
            (block_center(p(0, 64, 0)), GameEventContext::default()),
        ]
    );
}

#[test]
fn water_into_a_lit_candle_posts_block_change() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    let candle = sw("candle", &[("lit", "true")]);
    world.put(pos, candle);
    let water = crate::fluids::state::fluid_state(s("water"));
    assert!(crate::fluids::hold::place_liquid(
        &mut world, pos, candle, water
    ));
    assert_eq!(world.state(pos), sw("candle", &[("waterlogged", "true")]));
    assert_eq!(
        of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE),
        [(block_center(pos), GameEventContext::default())]
    );
}

#[test]
fn a_frog_laying_spawn_posts_block_place() {
    let at = Vec3::new(8.5, 64.0, 8.5);
    let mut h = Harness::new("minecraft:frog", at);
    h.world.listen(p(8, 64, 8), 16);
    h.world.put(p(8, 63, 7), s("water"));
    let mut memories = Memories::default();
    for memory in [
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::IsPregnant,
    ] {
        memories.register(memory);
    }
    memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Point(at),
            speed: 1.0,
            close_enough: 0,
        }),
    );
    memories.set(MemoryId::IsPregnant, MemoryValue::Bool(true));
    let mut behavior = TryLaySpawnOnFluidNearLand {
        spawn_block: "minecraft:frogspawn",
    };
    h.run(|cx| cx.mob.base_mut().on_ground = true);
    assert!(h.run(|cx| behavior.trigger(cx, &mut memories, 0)));
    assert_eq!(
        of_event(&h.world.take_game_events(), GameEvent::BLOCK_PLACE),
        [(
            block_center(p(8, 64, 7)),
            GameEventContext::of_entity_and_state(EntityRef::Stored(h.id), s("frogspawn"))
        )]
    );
}

#[test]
fn a_villager_replanting_posts_block_place() {
    let mut h = Harness::new("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    h.world.listen(p(3, 64, 3), 16);
    let farmer = profession_id("farmer").unwrap();
    let seeds = ItemId::from_name("minecraft:wheat_seeds").unwrap();
    let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind else {
        panic!("not a mob");
    };
    let state = villager::state_mut(mob).unwrap();
    state.data.profession = farmer;
    state.inventory.add_item(ItemStack::of(seeds, 1));
    h.world.put(p(0, 62, 0), s("farmland"));
    let mut memories = Memories::default();
    for memory in [
        MemoryId::LookTarget,
        MemoryId::WalkTarget,
        MemoryId::SecondaryJobSite,
    ] {
        memories.register(memory);
    }
    let mut harvest = VillagerBehavior::HARVEST_FARMLAND;
    assert!(h.run(|cx| harvest.check_extra(cx, &mut memories)));
    h.run(|cx| harvest.start(cx, &mut memories, 100));
    h.run(|cx| harvest.tick(cx, &mut memories, 101));
    assert_eq!(
        of_event(&h.world.take_game_events(), GameEvent::BLOCK_PLACE),
        [(
            block_center(p(0, 63, 0)),
            GameEventContext::of_entity_and_state(EntityRef::Stored(h.id), s("wheat"))
        )]
    );
}

/// The spawn reason saved with a bee stays; the hook is asked with `BEEHIVE`.
#[test]
fn a_released_bee_keeps_its_saved_spawn_reason() {
    for (saved, kept) in [
        (Some("BREEDING"), SpawnReason::Breeding),
        (None, SpawnReason::Natural),
    ] {
        let mut world = listening();
        let pos = p(0, 64, 0);
        hive_with_bee(&mut world, pos, "0", false);
        if let Some(saved) = saved {
            with_live(&mut world, pos, |_, live| {
                let LiveState::Beehive(hive) = &mut live.state else {
                    panic!("not a hive");
                };
                hive.stored[0]
                    .entity_data
                    .insert("Paper.SpawnReason", saved);
            })
            .unwrap();
        }
        let hooks = std::sync::Arc::new(RecordingHooks::new());
        world.context().hooks = hooks.clone();
        world.context().environment.day_time = 1000;
        ticker(&mut world, pos);
        let bee = bee_of(&world);
        let entity = world.context_ref().entities.get(bee).unwrap();
        assert_eq!(entity.base.spawn_reason, Some(kept));
        let asked = hooks
            .calls_of(HookId::EntitySpawn)
            .into_iter()
            .any(|call| {
                matches!(call, Call::EntitySpawn(_, event) if event.reason == SpawnReason::Beehive)
            });
        assert!(asked);
    }
}

/// Every bee a release refuses stays in the hive, in order: a cancelled spawn on a harvest,
/// or the night for a release that is not an emergency.
#[test]
fn a_refused_emptying_keeps_every_bee_in_the_hive() {
    let nectar_flags = |world: &mut MemoryWorld, pos: BlockPos| {
        with_live(world, pos, |_, live| {
            let LiveState::Beehive(hive) = &mut live.state else {
                panic!("not a hive");
            };
            hive.stored
                .iter()
                .map(Occupant::has_nectar)
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    let pos = p(0, 64, 0);
    let mut world = listening();
    hive_with_bee(&mut world, pos, "5", false);
    hive_with_bee(&mut world, pos, "5", true);
    let hooks = std::sync::Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntitySpawn, Answer::Cancel);
    world.context().hooks = hooks;
    let mut held = item("shears");
    click_hive(&mut world, pos, &mut held, false);
    assert_eq!(nectar_flags(&mut world, pos), [false, true]);
    let bee_type = types::type_id("minecraft:bee").unwrap();
    assert!(
        world
            .context_ref()
            .entities
            .iter()
            .all(|entity| entity.base.type_id != bee_type)
    );

    let mut world = listening();
    hive_with_bee(&mut world, pos, "0", true);
    hive_with_bee(&mut world, pos, "0", false);
    world.context().environment.day_time = 18_000;
    let state = world.state(pos);
    let released = empty_all_living(&mut world, pos, state, None, BeeReleaseStatus::BeeReleased);
    assert!(released.is_empty());
    assert_eq!(nectar_flags(&mut world, pos), [true, false]);
}
