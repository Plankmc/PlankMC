//! Game events posted by golems, cubes, endermen, raiders and dying mobs.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::{evoker, fox, ravager, shulker, snow_golem, wandering_trader};
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::kinds::cow::DispenserShear;
use crate::entity::mob::species::Species;
use crate::entity::mob::{Mob, death, pickup, saddle};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{HookId, ItemRef, TargetReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::DamageSource;
use crate::world::game_event::{GameEvent, events::block_center};
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;
const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

/// A stone floor under y 64 around the origin.
fn floor(world: &mut MemoryWorld) {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -24..=24 {
        for z in -24..=24 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
}

/// The record of `id` has ticked: its equipment changes are told.
fn ticked(world: &mut MemoryWorld, id: i32) {
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 1;
}

/// A ticked mob of type `type_name` on a floor, with a listener around it.
fn listening(type_name: &str) -> Harness {
    let mut h = Harness::new(type_name, AT);
    floor(&mut h.world);
    let id = h.id;
    ticked(&mut h.world, id);
    h.world.listen(BlockPos::new(0, 64, 0), 16);
    h.world.take_game_events();
    h
}

fn give(world: &mut MemoryWorld, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = if item.is_empty() {
        ItemId::AIR
    } else {
        ItemId::from_name(item).unwrap()
    };
    world.set_players(vec![facts]);
}

fn stack(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

/// The posts since the last call: event, origin and source.
fn seen(world: &mut MemoryWorld) -> Vec<(GameEvent, Vec3, Option<EntityRef>)> {
    world
        .take_game_events()
        .into_iter()
        .map(|post| (post.event, post.origin, post.context.source))
        .collect()
}

fn mob(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

#[test]
fn a_sheared_snow_golem_posts_shear_with_the_player() {
    let mut h = listening("minecraft:snow_golem");
    give(&mut h.world, "minecraft:shears");
    let result = h.mob(|cx| super::interact(cx, PLAYER, Hand::Main));
    assert!(matches!(result, InteractionResult::Success(_)));
    // The click the golem took follows its shear (`Mob.interact`).
    let player = Some(EntityRef::Player(PLAYER));
    assert_eq!(
        seen(&mut h.world),
        [
            (GameEvent::SHEAR, AT, player),
            (GameEvent::ENTITY_INTERACT, AT, player)
        ]
    );

    // The dispenser posts its own event: the golem's part posts none.
    let mut h = listening("minecraft:snow_golem");
    let by = DispenserShear {
        block: BlockPos::new(0, 63, 0),
        item: ItemRef {
            item: "minecraft:shears",
            count: 1,
        },
    };
    assert!(h.mob(|cx| snow_golem::shear_for_dispenser(cx, by)));
    assert_eq!(seen(&mut h.world), []);

    // A cancelled shear keeps the pumpkin and posts nothing.
    let mut h = listening("minecraft:snow_golem");
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::ShearEntity, Answer::Cancel);
    h.world.context().hooks = hooks;
    give(&mut h.world, "minecraft:shears");
    let result = h.mob(|cx| super::interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Pass);
    assert!(h.mob(|cx| snow_golem::has_pumpkin(cx.mob())));
    assert_eq!(seen(&mut h.world), []);
}

#[test]
fn evoker_fangs_post_entity_place_where_each_one_stands() {
    let mut h = Harness::new("minecraft:evoker", AT);
    floor(&mut h.world);
    // The line of fangs runs past an event's reach: the listener sits half way along it.
    h.world.listen(BlockPos::new(10, 64, 0), 16);
    let pig = h.world.add_mob("minecraft:pig", Vec3::new(8.5, 64.0, 0.5));
    let caster = Some(EntityRef::Stored(h.id));
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(pig)), TargetReason::ClosestEntity);
        evoker::cast_fangs(cx);
    });
    let posts = seen(&mut h.world);
    let fangs: Vec<Vec3> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|e| {
            crate::entity::types::type_name(e.base.type_id) == Some("minecraft:evoker_fangs")
        })
        .map(|e| e.base.pos)
        .collect();
    assert!(!fangs.is_empty());
    assert_eq!(posts.len(), fangs.len());
    for (event, origin, source) in posts {
        assert_eq!(event, GameEvent::ENTITY_PLACE);
        assert_eq!(source, caster);
        assert!(fangs.contains(&origin), "{origin:?}");
    }
}

#[test]
fn each_summoned_vex_posts_entity_place_at_its_block_centre() {
    let mut h = listening("minecraft:evoker");
    let caster = Some(EntityRef::Stored(h.id));
    h.run(evoker::cast_summon);
    let posts = seen(&mut h.world);
    let bound: Vec<Vec3> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Mob(mob) => match &mob.species {
                Species::Vex(vex) => vex.bound_origin.map(block_center),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(posts.len(), 3);
    assert_eq!(bound.len(), 3);
    for (event, origin, source) in posts {
        assert_eq!(event, GameEvent::ENTITY_PLACE);
        assert_eq!(source, caster);
        assert!(bound.contains(&origin), "{origin:?} {bound:?}");
        assert_eq!(origin.y, 65.5);
    }
}

#[test]
fn a_shulker_posts_container_open_close_and_teleport() {
    let mut h = listening("minecraft:shulker");
    let source = Some(EntityRef::Stored(h.id));
    h.mob(|cx| shulker::set_raw_peek(cx, 100));
    h.mob(|cx| shulker::set_raw_peek(cx, 0));
    assert_eq!(
        seen(&mut h.world),
        [
            (GameEvent::CONTAINER_OPEN, AT, source),
            (GameEvent::CONTAINER_CLOSE, AT, source),
        ]
    );
    let moved = (0..64).any(|_| h.mob(shulker::teleport_somewhere));
    assert!(moved);
    assert_eq!(
        seen(&mut h.world),
        [(GameEvent::TELEPORT, Vec3::new(0.5, 64.5, 0.5), source)]
    );
}

#[test]
fn a_ravager_roar_posts_entity_action() {
    let mut h = listening("minecraft:ravager");
    let source = Some(EntityRef::Stored(h.id));
    h.mob(ravager::roar);
    assert_eq!(seen(&mut h.world), [(GameEvent::ENTITY_ACTION, AT, source)]);
}

/// A villager killed by a zombie, at the given difficulty: what was posted for the death.
fn zombie_kills_villager(difficulty: i32) -> Vec<(GameEvent, Vec3, Option<EntityRef>)> {
    let mut h = listening("minecraft:zombie");
    h.world.context().environment.difficulty = difficulty;
    let villager = h
        .world
        .add_mob("minecraft:villager", Vec3::new(1.5, 64.0, 0.5));
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.causing = Some(EntityRef::Stored(h.id));
    source.direct = Some(EntityRef::Stored(h.id));
    mob(&mut h.world, villager).living.health = 0.0;
    h.world.take_game_events();
    death::die(&mut h.world, villager, &source);
    seen(&mut h.world)
        .into_iter()
        .filter(|(event, _, _)| *event == GameEvent::ENTITY_DIE)
        .collect()
}

#[test]
fn an_infected_villager_posts_no_entity_die() {
    // Hard always infects, so the killer's `killedEntity` says no; easy never does.
    assert_eq!(zombie_kills_villager(3), []);
    assert_eq!(zombie_kills_villager(1).len(), 1);
}

#[test]
fn equipment_dropped_at_death_posts_unequip_after_entity_die() {
    let mut h = listening("minecraft:zombie");
    let (id, source) = (h.id, Some(EntityRef::Stored(h.id)));
    let zombie = mob(&mut h.world, id);
    zombie
        .mob
        .equipment
        .set(EquipmentSlot::Head, stack("minecraft:iron_helmet"));
    zombie.mob.drop_chances.set(EquipmentSlot::Head, 2.0);
    zombie.living.health = 0.0;
    death::die(&mut h.world, id, &DamageSource::of("minecraft:generic"));
    assert_eq!(
        seen(&mut h.world),
        [
            (GameEvent::ENTITY_DIE, AT, source),
            (GameEvent::UNEQUIP, AT, source),
        ]
    );
}

#[test]
fn a_picked_up_helmet_posts_equip() {
    let mut h = listening("minecraft:zombie");
    let source = Some(EntityRef::Stored(h.id));
    h.mob(|cx| pickup::equip_stack(cx, stack("minecraft:iron_helmet")));
    assert_eq!(seen(&mut h.world), [(GameEvent::EQUIP, AT, source)]);
}

#[test]
fn a_saddle_put_on_a_pig_posts_equip() {
    let mut h = listening("minecraft:pig");
    let source = Some(EntityRef::Stored(h.id));
    assert!(h.mob(saddle::equip_saddle));
    assert_eq!(seen(&mut h.world), [(GameEvent::EQUIP, AT, source)]);
}

#[test]
fn a_fox_mouth_item_posts_unequip() {
    let mut h = listening("minecraft:fox");
    let source = Some(EntityRef::Stored(h.id));
    assert!(h.mob(|cx| fox::pick_up_item(cx, 999, &stack("minecraft:sweet_berries"))));
    assert_eq!(seen(&mut h.world), [(GameEvent::UNEQUIP, AT, source)]);
}

#[test]
fn an_allay_posts_unequip_when_given_and_relieved_of_an_item() {
    let mut h = listening("minecraft:allay");
    let source = Some(EntityRef::Stored(h.id));
    // Each click the allay took follows its change of hand (`Mob.interact`).
    let posts = [
        (GameEvent::UNEQUIP, AT, source),
        (
            GameEvent::ENTITY_INTERACT,
            AT,
            Some(EntityRef::Player(PLAYER)),
        ),
    ];
    give(&mut h.world, "minecraft:diamond");
    h.mob(|cx| super::interact(cx, PLAYER, Hand::Main));
    assert_eq!(seen(&mut h.world), posts);
    give(&mut h.world, "");
    h.mob(|cx| super::interact(cx, PLAYER, Hand::Main));
    assert_eq!(seen(&mut h.world), posts);
}

/// The trader's drink: the bottle into the hand, the finished bucket, the emptied hand.
#[test]
fn a_drinking_trader_posts_each_change_of_hand() {
    let mut h = listening("minecraft:wandering_trader");
    let id = h.id;
    let post = (GameEvent::UNEQUIP, AT, Some(EntityRef::Stored(id)));
    let mut goal = wandering_trader::TraderGoal::UseItem(wandering_trader::UseItem::milk());
    h.run(|cx| goal.start(cx));
    assert_eq!(seen(&mut h.world), [post]);
    crate::entity::mob::living::with_living(&mut h.world, id, |state, ctx| {
        crate::inventory::use_state::complete_using_item(state, ctx);
    });
    let posts = seen(&mut h.world);
    assert!(posts.contains(&post), "{posts:?}");
    h.run(|cx| goal.stop(cx));
    assert_eq!(seen(&mut h.world), [post]);
}
