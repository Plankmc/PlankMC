//! Game events posted by pistons, growth and other block behaviour.

use plank_data::blocks::{block, default_state};
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use crate::blocks::sign::SignEditors;
use crate::entity::EntityRef;
use crate::entity::push_up::turtle_egg_fall_on;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::UseContext;
use crate::loot::random::LegacyRandom;
use crate::world::game_event::{GameEvent, block_center};
use crate::world::memory::{GameEventPost, MemoryWorld};
use crate::world::{BlockWorld, Direction, PlayerFacts};

const AT: BlockPos = BlockPos::new(8, 64, 8);
const PLAYER: i32 = 9;

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(properties)
        .unwrap()
}

/// One post at the centre of [`AT`] with these facts.
fn assert_post(
    posts: &[GameEventPost],
    event: GameEvent,
    source: Option<EntityRef>,
    state: Option<u16>,
) {
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].event, event);
    assert_eq!(posts[0].origin, block_center(AT));
    assert_eq!(posts[0].context.source, source);
    assert_eq!(posts[0].context.affected_state, state);
}

/// A survival player's use of `item` on the statue at [`AT`].
fn statue_use(world: &mut MemoryWorld, item: &str) {
    let placer = Placer {
        entity_id: PLAYER,
        uuid: 0xAB,
        mode: GameMode::Survival,
        yaw: 180.0,
        pitch: 60.0,
        eyes: Vec3::new(8.5, 65.62, 10.5),
        feet: Vec3::new(8.5, 64.0, 10.5),
        secondary_use: false,
        op_level: 0,
    };
    let mut stack = if item.is_empty() {
        ItemStack::default()
    } else {
        ItemStack::of(ItemId::from_name(item).unwrap(), 1)
    };
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let mut context = UseContext {
        luck: 0.0,
        placer: &placer,
        signs: &mut signs,
        random: &mut random,
        containers: &mut hook,
        sequences: None,
        hotbar: None,
        fall_flying: false,
    };
    let hit = Hit {
        pos: AT,
        face: Direction::Up,
        location: Vec3::new(8.5, 65.0, 8.5),
        inside: false,
    };
    let state = world.state(AT);
    crate::blocks::golem_statue::use_item_on(
        world,
        &mut context,
        Hand::Main,
        &mut stack,
        state,
        hit,
    );
}

/// Posing a statue posts `BLOCK_CHANGE` with the player and no state; a use that passes posts
/// nothing.
#[test]
fn posing_a_golem_statue_posts_block_change() {
    let player = Some(EntityRef::Player(PLAYER));
    for (statue, item, posed) in [
        ("copper_golem_statue", "minecraft:stick", true),
        ("copper_golem_statue", "minecraft:honeycomb", false),
        ("waxed_copper_golem_statue", "minecraft:honeycomb", true),
        ("copper_golem_statue", "", false),
        ("waxed_copper_golem_statue", "minecraft:iron_axe", false),
    ] {
        let mut world = MemoryWorld::new();
        world.put(AT, s(statue));
        world.listen(AT, 16);
        statue_use(&mut world, item);
        let posts = world.take_game_events();
        if posed {
            assert_post(&posts, GameEvent::BLOCK_CHANGE, player, None);
        } else {
            assert!(posts.is_empty(), "{statue} {item}: {posts:?}");
        }
    }
}

/// Trampling one egg off a clutch posts `BLOCK_DESTROY` with the old state and no source; the
/// last egg posts it once, through the block's destruction.
#[test]
fn trampled_turtle_eggs_post_block_destroy() {
    for eggs in ["3", "2", "1"] {
        let mut world = MemoryWorld::new();
        let old = sw("turtle_egg", &[("eggs", eggs)]);
        world.put(AT, old);
        world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(8.5, 64.4375, 8.5)));
        world.listen(AT, 16);
        for _ in 0..200 {
            if world.state(AT) != old {
                break;
            }
            turtle_egg_fall_on(&mut world, old, AT, EntityRef::Player(PLAYER));
        }
        assert_ne!(world.state(AT), old);
        assert_post(
            &world.take_game_events(),
            GameEvent::BLOCK_DESTROY,
            None,
            Some(old),
        );
    }
}
