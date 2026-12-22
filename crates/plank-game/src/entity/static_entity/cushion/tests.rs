//! Cushions: placing from the item, breaking, the lightning bolt and the periodic check.

#![allow(clippy::float_cmp, reason = "exact positions and angles")]

use std::sync::Arc;

use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, ChunkPos, GameMode, Vec3};

use super::use_item;
use crate::entity::events::EntityEvent;
use crate::entity::index::Visibility;
use crate::entity::players::NoPlayers;
use crate::entity::static_entity::{self, StaticKind, hanging, place};
use crate::entity::{Entity, EntityKind, EntityRef, lightning};
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::rules::SpawnProtection;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::DamageSource;
use crate::world::events::{Particle, WorldEvent};
use crate::world::game_event::GameEvent;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Direction, PlayerFacts};

const PLAYER: i32 = 1000;
/// The floor block the cushions of these tests stand on.
const FLOOR: BlockPos = BlockPos::new(8, 63, 8);
const SPOT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

/// A stone floor, ticking, with one survival player.
fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, 63, z), state("minecraft:stone"));
        }
    }
    world.context().rules.entity_drops = true;
    world.context().rules.mob_griefing = true;
    world
        .context()
        .entities
        .set_chunk_level(ChunkPos::new(0, 0), Visibility::Ticking);
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(8.5, 64.0, 6.5)));
    // Game events are recorded where something listens.
    world.listen(FLOOR, 16);
    world
}

fn placer(yaw: f32) -> Placer {
    Placer {
        entity_id: PLAYER,
        uuid: 1000,
        mode: GameMode::Survival,
        yaw,
        pitch: 45.0,
        eyes: Vec3::new(8.5, 65.62, 6.5),
        feet: Vec3::new(8.5, 64.0, 6.5),
        secondary_use: false,
        op_level: 0,
    }
}

fn cushions_of(color: &str) -> ItemStack {
    ItemStack::of(
        ItemId::from_name(&format!("minecraft:{color}_cushion")).unwrap(),
        2,
    )
}

fn top_of(pos: BlockPos, location: Vec3) -> Hit {
    Hit {
        pos,
        face: Direction::Up,
        location,
        inside: false,
    }
}

/// Uses `stack` on `hit`; the result.
fn use_on(world: &mut MemoryWorld, stack: &mut ItemStack, hit: Hit) -> InteractionResult {
    use_item(world, &placer(100.0), Hand::Main, stack, hit)
        .expect("a cushion item")
        .result
}

fn cushions(world: &MemoryWorld) -> Vec<&Entity> {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| {
            matches!(&entity.kind, EntityKind::Static(stored)
                if stored.kind() == Some(StaticKind::Cushion))
        })
        .collect()
}

fn items(world: &MemoryWorld) -> Vec<(String, i32)> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some((
                item.stack().item().name().to_owned(),
                entity.base.invulnerable_time,
            )),
            _ => None,
        })
        .collect()
}

fn sounds(world: &MemoryWorld) -> Vec<u32> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect()
}

fn sound(name: &str) -> u32 {
    crate::blocks::sign::sound_id(name).unwrap()
}

/// A cushion standing on the floor at [`SPOT`].
fn placed(world: &mut MemoryWorld) -> i32 {
    let mut stack = cushions_of("red");
    let result = use_on(world, &mut stack, top_of(FLOOR, SPOT));
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    cushions(world)[0].base.id
}

#[test]
fn the_item_places_a_cushion_on_the_top_of_a_block() {
    let mut world = world();
    let mut stack = cushions_of("red");
    stack.set(
        ComponentType::CUSTOM_NAME,
        ComponentValue::Text(Arc::new(Text::literal("Nap"))),
    );
    let at = Vec3::new(8.2, 64.0, 8.9);
    assert_eq!(
        use_on(&mut world, &mut stack, top_of(FLOOR, at)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(stack.count(), 1);
    let found = cushions(&world);
    let [cushion] = found.as_slice() else {
        panic!("one cushion")
    };
    // The middle of the cell, at the clicked height; the nearest quarter turn.
    assert_eq!(cushion.base.pos, SPOT);
    assert_eq!(cushion.base.yaw, 90.0);
    let EntityKind::Static(stored) = &cushion.kind else {
        panic!("static")
    };
    assert_eq!(stored.raw.string("color"), Some("red"));
    assert!(stored.raw.contains_key("CustomName"));
    assert_eq!(stored.block_pos(), Some(BlockPos::new(8, 64, 8)));
    assert_eq!(sounds(&world), [sound("minecraft:entity.cushion.place")]);
    assert!(
        world
            .game_events()
            .iter()
            .any(|post| post.event == GameEvent::ENTITY_PLACE && post.origin == SPOT)
    );

    // The same place again: a cushion is there.
    assert_eq!(
        use_on(&mut world, &mut stack, top_of(FLOOR, SPOT)),
        InteractionResult::Fail
    );
    // A side face.
    let side = Hit {
        face: Direction::North,
        ..top_of(BlockPos::new(3, 63, 3), Vec3::new(3.5, 63.5, 3.0))
    };
    assert_eq!(
        use_on(&mut world, &mut stack, side),
        InteractionResult::Fail
    );
    assert_eq!(stack.count(), 1);
    assert_eq!(cushions(&world).len(), 1);
}

#[test]
fn a_cushion_needs_an_open_spot_with_something_below() {
    let mut world = world();
    let cell = BlockPos::new(8, 64, 8);
    let mut stack = cushions_of("white");
    let hit = top_of(FLOOR, SPOT);
    // Suffocating, and then merely solid, blocks around the spot it would rest on.
    for block in ["minecraft:stone", "minecraft:glass"] {
        world.put(cell, state(block));
        assert_eq!(
            use_on(&mut world, &mut stack, hit),
            InteractionResult::Fail,
            "{block}"
        );
    }
    world.put(cell, state("minecraft:air"));
    // Nothing right below that height.
    let floating = top_of(FLOOR, Vec3::new(8.5, 64.5, 8.5));
    assert_eq!(
        use_on(&mut world, &mut stack, floating),
        InteractionResult::Fail
    );
    assert!(cushions(&world).is_empty());
    assert_eq!(
        use_on(&mut world, &mut stack, hit),
        InteractionResult::Success(SwingSource::Client)
    );
}

#[test]
fn a_cushion_rests_on_a_slab_and_inside_a_cauldron() {
    let mut world = world();
    let slab = BlockPos::new(3, 64, 3);
    world.put(slab, state("minecraft:stone_slab"));
    let mut stack = cushions_of("lime");
    let on_slab = top_of(slab, Vec3::new(3.5, 64.5, 3.5));
    assert_eq!(
        use_on(&mut world, &mut stack, on_slab),
        InteractionResult::Success(SwingSource::Client)
    );
    // A slab does not give way: the cushion's cell is the one above, its height the slab's.
    assert_eq!(cushions(&world)[0].base.pos, Vec3::new(3.5, 64.5, 3.5));

    let cauldron = BlockPos::new(8, 64, 8);
    world.put(cauldron, state("minecraft:cauldron"));
    let mut stack = cushions_of("blue");
    // The client names the top face for any aim into a cauldron; the collision shape
    // decides. An inner wall is a side face there.
    let at_wall = top_of(cauldron, Vec3::new(8.125, 64.6, 8.5));
    assert_eq!(
        use_on(&mut world, &mut stack, at_wall),
        InteractionResult::Fail
    );
    let at_floor = top_of(cauldron, Vec3::new(8.5, 64.25, 8.5));
    let mut above = placer(0.0);
    above.eyes = Vec3::new(8.5, 66.62, 8.5);
    let done = use_item(&mut world, &above, Hand::Main, &mut stack, at_floor).unwrap();
    assert_eq!(done.result, InteractionResult::Success(SwingSource::Client));
    assert!(
        cushions(&world)
            .iter()
            .any(|c| c.base.pos == Vec3::new(8.5, 64.25, 8.5))
    );
}

#[test]
fn other_items_are_not_cushions() {
    let mut world = world();
    let mut stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
    let hit = top_of(FLOOR, SPOT);
    assert!(use_item(&mut world, &placer(0.0), Hand::Main, &mut stone, hit).is_none());
}

fn attack() -> DamageSource {
    let mut source = DamageSource::of("minecraft:player_attack");
    source.direct = Some(EntityRef::Player(PLAYER));
    source.causing = Some(EntityRef::Player(PLAYER));
    source
}

#[test]
fn a_hit_breaks_the_cushion_and_drops_its_item() {
    for (mode, drops, rule, refused) in [
        (GameMode::Survival, true, true, false),
        (GameMode::Creative, false, true, false),
        (GameMode::Survival, false, false, false),
        (GameMode::Adventure, false, true, true),
    ] {
        let mut world = world();
        let id = placed(&mut world);
        let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(8.5, 64.0, 6.5));
        facts.game_mode = mode;
        world.set_players(vec![facts]);
        world.context().rules.entity_drops = rule;
        let _ = world.context().events.entities.take();
        assert_eq!(
            static_entity::hurt(&mut world, id, &attack()),
            !refused,
            "{mode:?}"
        );
        assert_eq!(cushions(&world).len(), usize::from(refused), "{mode:?}");
        let expected: &[(String, i32)] = if drops {
            &[("minecraft:red_cushion".to_owned(), 0)]
        } else {
            &[]
        };
        assert_eq!(items(&world), expected, "{mode:?} {rule}");
        let broke = sounds(&world).contains(&sound("minecraft:entity.cushion.break"));
        assert_eq!(broke, !refused, "{mode:?}");
        if !refused {
            let wool = state("minecraft:red_wool");
            assert!(world.context_ref().events.events().iter().any(|event| {
                matches!(event, WorldEvent::Particles { particle: Particle::Block(s), count: 10, .. }
                    if *s == wool)
            }));
            assert!(
                world
                    .game_events()
                    .iter()
                    .any(|post| post.event == GameEvent::ENTITY_DIE)
            );
        }
    }
}

#[test]
fn spawn_protection_and_mob_griefing_keep_a_cushion() {
    let mut world = world();
    let id = placed(&mut world);
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(8.5, 64.0, 6.5));
    facts.spawn_protection = Some(SpawnProtection {
        spawn: BlockPos::new(8, 64, 8),
        radius: 16,
        any_ops: true,
        is_op: false,
        in_spawn_dimension: true,
    });
    world.set_players(vec![facts]);
    assert!(!static_entity::hurt(&mut world, id, &attack()));

    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 2.5));
    let mut by_mob = DamageSource::of("minecraft:mob_attack");
    by_mob.direct = Some(EntityRef::Stored(zombie));
    by_mob.causing = Some(EntityRef::Stored(zombie));
    world.context().rules.mob_griefing = false;
    assert!(!static_entity::hurt(&mut world, id, &by_mob));
    assert_eq!(cushions(&world).len(), 1);
    world.context().rules.mob_griefing = true;
    assert!(static_entity::hurt(&mut world, id, &by_mob));
    assert!(cushions(&world).is_empty());
}

#[test]
fn a_lightning_bolt_breaks_a_cushion_and_its_item_outlasts_it() {
    let mut world = world();
    let cushion = placed(&mut world);
    world
        .context()
        .entities
        .get_mut(cushion)
        .unwrap()
        .base
        .invulnerable = true;
    let frame = {
        let spec = hanging::Spec {
            kind: StaticKind::ItemFrame,
            block: BlockPos::new(2, 64, 2),
            direction: 1,
            width: 0,
            height: 0,
            has_map: false,
            fixed: false,
        };
        let raw = hanging::new_raw("minecraft:item_frame", &spec, None);
        place::spawn(&mut world, raw).unwrap()
    };
    let stand = place::spawn(
        &mut world,
        static_entity::armor_stand::new_raw(Vec3::new(4.5, 64.0, 4.5), 0.0, None),
    )
    .unwrap();
    let bolt = 999;
    for target in [frame, stand, cushion] {
        lightning::thunder_hit(&mut world, &mut NoPlayers, EntityRef::Stored(target), bolt);
    }
    // Block-attached entities and stands ignore the bolt.
    let entities = &world.context_ref().entities;
    assert!(entities.get(frame).is_some() && entities.get(stand).is_some());
    assert!(cushions(&world).is_empty());
    assert_eq!(items(&world), [("minecraft:red_cushion".to_owned(), 20)]);
}

#[test]
fn a_cushion_that_lost_its_support_drops_at_the_next_check() {
    let mut world = world();
    let id = placed(&mut world);
    world.step(250);
    assert_eq!(cushions(&world).len(), 1, "a supported cushion stays");
    world.put(FLOOR, state("minecraft:air"));
    // The check runs every 101 ticks of its life, the first one offset by its id.
    let life = world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .tick_count;
    let due = (life + id % 100) / 101 * 101 + 101 - id % 100;
    world.step(u32::try_from(due - life - 1).unwrap());
    assert_eq!(cushions(&world).len(), 1, "not before the check");
    world.step(1);
    assert!(cushions(&world).is_empty());
    assert_eq!(items(&world).len(), 1);
}

#[test]
fn lava_and_fire_break_a_cushion() {
    for block in ["minecraft:lava", "minecraft:fire", "minecraft:water"] {
        let mut world = world();
        let _ = placed(&mut world);
        // The walls keep the fluid where it is.
        for side in [(7, 8), (9, 8), (8, 7), (8, 9)] {
            world.put(BlockPos::new(side.0, 64, side.1), state("minecraft:stone"));
        }
        world.put(BlockPos::new(8, 64, 8), state(block));
        let _ = world.context().events.entities.take();
        world.step(101);
        let stays = block == "minecraft:water";
        assert_eq!(cushions(&world).len(), usize::from(stays), "{block}");
    }
}

#[test]
fn a_cushion_placed_in_fire_breaks_at_once() {
    let mut world = world();
    world.put(BlockPos::new(8, 64, 8), state("minecraft:fire"));
    let mut stack = cushions_of("red");
    assert_eq!(
        use_on(&mut world, &mut stack, top_of(FLOOR, SPOT)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert!(cushions(&world).is_empty());
    assert_eq!(items(&world).len(), 1);
    assert_eq!(stack.count(), 1);
}

/// The bolt keeps striking its box after the cushion broke: the dropped item is still
/// invulnerable then.
#[test]
fn the_item_of_a_struck_cushion_survives_the_bolt() {
    let mut world = world();
    let cushion = placed(&mut world);
    let bolt = lightning::create(&mut world, SPOT);
    let bolt = crate::entity::add_fresh_entity(&mut world, bolt);
    world.step(12);
    assert!(
        world.context_ref().entities.get(cushion).is_none(),
        "struck"
    );
    assert!(
        world
            .context_ref()
            .entities
            .get(bolt)
            .is_none_or(|e| e.base.tick_count > 2),
        "the bolt ran"
    );
    let found: Vec<String> = items(&world).into_iter().map(|(name, _)| name).collect();
    assert_eq!(found, ["minecraft:red_cushion"]);
}

/// `Entity.load` reads no passenger list: the `entity_data` of an item brings no riders into
/// the placed entity, neither now nor after it is saved and loaded again.
#[test]
fn item_entity_data_brings_no_passengers() {
    use crate::entity::nbt::{Decoded, decode, encode};
    use plank_items::components::nbt::TypedData;
    use plank_items::registry::{EntityTypes, Ref};
    use plank_nbt::{Compound, Tag};

    let with_rider = |item: &str, kind: &str| {
        let rider = Compound::new().with("id", "minecraft:command_block_minecart");
        let data = TypedData::<EntityTypes>::new(
            Ref::from_name(kind).unwrap(),
            Compound::new().with("Passengers", Tag::List(vec![Tag::Compound(rider)])),
        );
        let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), 1);
        stack.set(
            ComponentType::ENTITY_DATA,
            ComponentValue::EntityData(Arc::new(data)),
        );
        stack
    };
    for (item, kind) in [
        ("minecraft:red_cushion", "minecraft:cushion"),
        ("minecraft:armor_stand", "minecraft:armor_stand"),
        ("minecraft:item_frame", "minecraft:item_frame"),
    ] {
        let mut world = world();
        world.put(BlockPos::new(8, 64, 9), state("minecraft:stone"));
        let mut stack = with_rider(item, kind);
        let result = if kind == "minecraft:cushion" {
            use_on(&mut world, &mut stack, top_of(FLOOR, SPOT))
        } else {
            let hit = if kind == "minecraft:item_frame" {
                Hit {
                    pos: BlockPos::new(8, 64, 9),
                    face: Direction::North,
                    location: Vec3::new(8.5, 64.5, 9.0),
                    inside: false,
                }
            } else {
                top_of(FLOOR, SPOT)
            };
            place::use_on(&mut world, &placer(0.0), Hand::Main, &mut stack, hit)
                .expect("a placing item")
                .result
        };
        assert!(result.consumes_action(), "{kind}: {result:?}");
        let placed = world
            .context_ref()
            .entities
            .iter()
            .find(|e| matches!(e.kind, EntityKind::Static(_)))
            .expect("placed");
        assert!(placed.base.passengers.is_empty(), "{kind}");
        let saved = encode(placed).expect("saved");
        assert_eq!(saved.get("Passengers"), None, "{kind}");
        let Decoded::Record(loaded) = decode(&saved) else {
            panic!("{kind} loads again");
        };
        assert!(loaded.base.passengers.is_empty(), "{kind}");
    }
}
