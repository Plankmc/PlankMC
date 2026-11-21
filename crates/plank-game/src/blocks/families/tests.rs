//! Family tests against hand-computed vanilla expectations, and the capture/replay order.

use plank_data::blocks::{BLOCKS, block, default_state};
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::state::{get, get_bool};
use super::{DEFERRED, Family, family, family_of_class};
use crate::blocks::sign::SignEditors;
use crate::interaction::place::{Placed, place_block_item};
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{InteractionResult, UseReply};
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use crate::world::ticks::{TickKind, has_scheduled_tick};
use crate::world::{BlockWorld, Direction};

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(properties)
        .unwrap()
}

fn placer(yaw: f32, pitch: f32) -> Placer {
    Placer {
        entity_id: 7,
        uuid: 0xAB,
        mode: GameMode::Creative,
        yaw,
        pitch,
        eyes: Vec3::new(0.5, 1.62, 3.5),
        feet: Vec3::new(0.5, 0.0, 3.5),
        secondary_use: false,
        op_level: 0,
    }
}

/// A click on `face` of `pos` at `cursor` (relative to `pos`).
fn hit(pos: BlockPos, face: Direction, cursor: [f64; 3]) -> Hit {
    Hit {
        pos,
        face,
        location: Vec3::new(
            f64::from(pos.x) + cursor[0],
            f64::from(pos.y) + cursor[1],
            f64::from(pos.z) + cursor[2],
        ),
        inside: false,
    }
}

/// The top face of `pos`, clicked in its centre.
fn top(pos: BlockPos) -> Hit {
    hit(pos, Direction::Up, [0.5, 1.0, 0.5])
}

fn place(world: &mut MemoryWorld, who: &Placer, item: &str, at: Hit) -> Placed {
    let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), 16);
    let mut signs = SignEditors::new();
    place_block_item(world, who, Hand::Main, &mut stack, at, &mut signs, true)
}

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn floor(world: &mut MemoryWorld) {
    for x in -3..=3 {
        for z in -3..=3 {
            world.put(p(x, -1, z), s("stone"));
        }
    }
}

#[test]
fn families_cover_every_probe_class() {
    let mut missing = Vec::new();
    for (index, b) in BLOCKS.iter().enumerate() {
        let class = plank_data::physics::block(index).unwrap().class;
        let mapped = family_of_class(class, b.name).is_some();
        let deferred = DEFERRED.iter().any(|(c, _)| *c == class);
        assert!(!(mapped && deferred), "{class} is both mapped and deferred");
        if !mapped && !deferred && !missing.contains(&class) {
            missing.push(class);
        }
    }
    assert!(missing.is_empty(), "classes without a family: {missing:?}");
    // No stale deferred entries, and every milestone is named.
    for (class, milestone) in DEFERRED {
        assert!(
            (0..BLOCKS.len()).any(|i| plank_data::physics::block(i).unwrap().class == *class),
            "{class} is not a probe class"
        );
        assert!(
            matches!(*milestone, "M9b" | "M10" | "M11" | "M12"),
            "{class}: {milestone}"
        );
    }
    assert_eq!(family(s("stone")), Family::Plain);
    assert_eq!(family(s("oak_log")), Family::Axis);
    assert_eq!(family(s("oak_stairs")), Family::Stairs);
    assert_eq!(family(s("redstone_wire")), Family::Wire);
    assert_eq!(family(s("sticky_piston")), Family::Piston);
    assert_eq!(family(s("water")), Family::Liquid);
    assert_eq!(family(s("rail")), Family::Rail);
    assert_eq!(family(s("detector_rail")), Family::Deferred);
}

#[test]
fn stairs_outer_corner_from_neighbours() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    // A bottom stair facing east in front (north) of the new one.
    world.put(
        p(0, 0, -1),
        sw("oak_stairs", &[("facing", "east"), ("half", "bottom")]),
    );
    // Facing north (yaw 180), on the floor: bottom half.
    let placed = place(
        &mut world,
        &placer(180.0, 30.0),
        "oak_stairs",
        top(p(0, -1, 0)),
    );
    assert_eq!(
        placed.result.swing(),
        crate::interaction::use_on::SwingSource::Client
    );
    let state = world.state(p(0, 0, 0));
    assert_eq!(get(state, "facing"), Some("north"));
    assert_eq!(get(state, "half"), Some("bottom"));
    // The front stair faces east, clockwise of north: outer right.
    assert_eq!(get(state, "shape"), Some("outer_right"));

    // Facing west in front: counter-clockwise of north, outer left.
    world.put(
        p(2, 0, -1),
        sw("oak_stairs", &[("facing", "west"), ("half", "bottom")]),
    );
    place(
        &mut world,
        &placer(180.0, 30.0),
        "oak_stairs",
        top(p(2, -1, 0)),
    );
    assert_eq!(get(world.state(p(2, 0, 0)), "shape"), Some("outer_left"));

    // A top half does not take the shape of a bottom neighbour.
    world.put(
        p(-2, 1, -1),
        sw("oak_stairs", &[("facing", "east"), ("half", "bottom")]),
    );
    world.put(p(-2, 2, 0), s("stone"));
    place(
        &mut world,
        &placer(180.0, 30.0),
        "oak_stairs",
        hit(p(-2, 2, 0), Direction::Down, [0.5, 0.0, 0.5]),
    );
    let top_stair = world.state(p(-2, 1, 0));
    assert_eq!(get(top_stair, "half"), Some("top"));
    assert_eq!(get(top_stair, "shape"), Some("straight"));
}

#[test]
fn stairs_shape_follows_a_new_neighbour() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    // A straight stair facing north, then a stair facing west placed behind it (south):
    // the first becomes an inner corner through its shape update.
    world.put(
        p(0, 0, 0),
        sw("oak_stairs", &[("facing", "north"), ("half", "bottom")]),
    );
    place(
        &mut world,
        &placer(90.0, 30.0),
        "oak_stairs",
        top(p(0, -1, 1)),
    );
    assert_eq!(get(world.state(p(0, 0, 1)), "facing"), Some("west"));
    assert_eq!(get(world.state(p(0, 0, 0)), "shape"), Some("inner_left"));
}

#[test]
fn slab_merges_into_double() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(0, 0, 0), sw("stone_slab", &[("type", "bottom")]));
    // Clicking the top of a bottom slab with the same slab merges it.
    let placed = place(
        &mut world,
        &placer(0.0, 60.0),
        "stone_slab",
        hit(p(0, 0, 0), Direction::Up, [0.5, 0.5, 0.5]),
    );
    assert!(placed.result.consumes_action());
    let state = world.state(p(0, 0, 0));
    assert_eq!(get(state, "type"), Some("double"));
    assert!(!get_bool(state, "waterlogged"));
    assert_eq!(world.state(p(0, 1, 0)), 0);

    // A different slab does not merge: it goes on top.
    world.put(p(1, 0, 0), sw("stone_slab", &[("type", "bottom")]));
    place(
        &mut world,
        &placer(0.0, 60.0),
        "oak_slab",
        hit(p(1, 0, 0), Direction::Up, [0.5, 0.5, 0.5]),
    );
    assert_eq!(get(world.state(p(1, 0, 0)), "type"), Some("bottom"));
    let oak = world.state(p(1, 1, 0));
    assert_eq!(family(oak), Family::Slab);
    assert_eq!(get(oak, "type"), Some("bottom"));

    // A side click in the upper half of a block makes a top slab.
    world.put(p(2, 0, 0), s("stone"));
    place(
        &mut world,
        &placer(90.0, 0.0),
        "stone_slab",
        hit(p(2, 0, 0), Direction::East, [1.0, 0.75, 0.5]),
    );
    assert_eq!(get(world.state(p(3, 0, 0)), "type"), Some("top"));
}

#[test]
fn door_hinge_from_neighbour_shapes() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let north = placer(180.0, 30.0);
    // Full blocks on the east (clockwise of north) side: hinge right.
    world.put(p(1, 0, 0), s("stone"));
    world.put(p(1, 1, 0), s("stone"));
    place(&mut world, &north, "oak_door", top(p(0, -1, 0)));
    let lower = world.state(p(0, 0, 0));
    assert_eq!(get(lower, "half"), Some("lower"));
    assert_eq!(get(lower, "facing"), Some("north"));
    assert_eq!(get(lower, "hinge"), Some("right"));
    let upper = world.state(p(0, 1, 0));
    assert_eq!(get(upper, "half"), Some("upper"));
    assert_eq!(get(upper, "hinge"), Some("right"));

    // Nothing around: the click position decides (west half → left).
    place(
        &mut world,
        &north,
        "oak_door",
        hit(p(-2, -1, 2), Direction::Up, [0.3, 1.0, 0.5]),
    );
    assert_eq!(get(world.state(p(-2, 0, 2)), "hinge"), Some("left"));
    place(
        &mut world,
        &north,
        "oak_door",
        hit(p(2, -1, 2), Direction::Up, [0.7, 1.0, 0.5]),
    );
    assert_eq!(get(world.state(p(2, 0, 2)), "hinge"), Some("right"));

    // A door on the west (counter-clockwise) side pairs: the new door hinges right.
    place(
        &mut world,
        &north,
        "oak_door",
        hit(p(-1, -1, 2), Direction::Up, [0.3, 1.0, 0.5]),
    );
    assert_eq!(get(world.state(p(-1, 0, 2)), "hinge"), Some("right"));

    // Removing the lower half removes the upper one through its shape update.
    world.set_block_default(p(0, 0, 0), 0, UpdateFlags::ALL);
    assert_eq!(world.state(p(0, 1, 0)), 0);
}

#[test]
fn torch_prefers_wall_at_45_degrees() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(0, 0, -1), s("stone"));
    world.put(p(0, 0, 0), s("short_grass"));
    // Clicking the grass replaces it, so the look order decides. At exactly 45° down,
    // facing north, north comes before down: a wall torch on the north wall.
    let grass = hit(p(0, 0, 0), Direction::Up, [0.5, 0.4, 0.5]);
    place(&mut world, &placer(180.0, 45.0), "torch", grass);
    let state = world.state(p(0, 0, 0));
    assert_eq!(family(state), Family::WallTorch);
    assert_eq!(get(state, "facing"), Some("south"));

    // One degree lower, down wins: a standing torch.
    world.put(p(2, 0, -1), s("stone"));
    world.put(p(2, 0, 0), s("short_grass"));
    let grass = hit(p(2, 0, 0), Direction::Up, [0.5, 0.4, 0.5]);
    place(&mut world, &placer(180.0, 46.0), "torch", grass);
    assert_eq!(world.state(p(2, 0, 0)), s("torch"));

    // Clicking the wall's face puts the torch on it whatever the angle.
    place(
        &mut world,
        &placer(180.0, 80.0),
        "torch",
        hit(p(0, 0, -1), Direction::Up, [0.5, 1.0, 0.5]),
    );
    assert_eq!(world.state(p(0, 1, -1)), s("torch"));
    // The wall torch pops when its wall goes.
    world.set_block_default(p(0, 0, -1), 0, UpdateFlags::ALL);
    assert_eq!(world.state(p(0, 0, 0)), 0);
}

#[test]
fn fence_connects_to_sturdy_face() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(1, 0, 0), s("stone"));
    world.put(p(-1, 0, 0), s("oak_leaves"));
    world.put(p(0, 0, -1), s("spruce_fence"));
    world.put(p(0, 0, 1), s("nether_brick_fence"));
    place(
        &mut world,
        &placer(0.0, 60.0),
        "oak_fence",
        top(p(0, -1, 0)),
    );
    let fence = world.state(p(0, 0, 0));
    assert!(get_bool(fence, "east"), "sturdy stone face");
    assert!(!get_bool(fence, "west"), "leaves are an exception");
    assert!(get_bool(fence, "north"), "another wooden fence");
    assert!(
        !get_bool(fence, "south"),
        "a nether brick fence is not wooden"
    );
    // The neighbouring fence connects back through its shape update.
    assert!(get_bool(world.state(p(0, 0, -1)), "south"));
    // Panes attach to walls and other panes.
    world.put(p(3, 0, 1), s("cobblestone_wall"));
    place(
        &mut world,
        &placer(0.0, 60.0),
        "glass_pane",
        top(p(3, -1, 0)),
    );
    assert!(get_bool(world.state(p(3, 0, 0)), "south"));
}

#[test]
fn wall_post_from_block_above() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    // A straight wall between two walls, nothing above: low sides, no post.
    world.put(p(0, 0, -1), s("cobblestone_wall"));
    world.put(p(0, 0, 1), s("cobblestone_wall"));
    place(
        &mut world,
        &placer(0.0, 60.0),
        "cobblestone_wall",
        top(p(0, -1, 0)),
    );
    let wall = world.state(p(0, 0, 0));
    assert_eq!(get(wall, "north"), Some("low"));
    assert_eq!(get(wall, "south"), Some("low"));
    assert_eq!(get(wall, "east"), Some("none"));
    assert!(!get_bool(wall, "up"));
    // A torch above forces the post (`wall_post_override`).
    world.set_block_default(p(0, 1, 0), s("torch"), UpdateFlags::ALL);
    assert!(get_bool(world.state(p(0, 0, 0)), "up"));
    // A full block above makes the sides tall and keeps the straight wall post-free.
    world.set_block_default(p(0, 1, 0), s("stone"), UpdateFlags::ALL);
    let wall = world.state(p(0, 0, 0));
    assert_eq!(get(wall, "north"), Some("tall"));
    assert!(!get_bool(wall, "up"));
    // A lone wall always has its post.
    place(
        &mut world,
        &placer(0.0, 60.0),
        "cobblestone_wall",
        top(p(3, -1, 3)),
    );
    assert!(get_bool(world.state(p(3, 0, 3)), "up"));
}

#[test]
fn bed_needs_replaceable_head() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let north = placer(180.0, 60.0);
    world.put(p(0, 0, -1), s("stone"));
    let refused = place(&mut world, &north, "red_bed", top(p(0, -1, 0)));
    assert_eq!(refused.result, InteractionResult::Fail);
    assert_eq!(world.state(p(0, 0, 0)), 0);

    world.put(p(0, 0, -1), s("short_grass"));
    place(&mut world, &north, "red_bed", top(p(0, -1, 0)));
    let foot = world.state(p(0, 0, 0));
    let head = world.state(p(0, 0, -1));
    assert_eq!(get(foot, "part"), Some("foot"));
    assert_eq!(get(head, "part"), Some("head"));
    assert_eq!(get(head, "facing"), Some("north"));
    // Breaking the foot removes the head.
    world.set_block_default(p(0, 0, 0), 0, UpdateFlags::ALL);
    assert_eq!(world.state(p(0, 0, -1)), 0);
}

#[test]
fn waterlogged_in_water_source() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(0, 0, 0), s("water"));
    world.put(p(2, 0, 0), sw("water", &[("level", "3")]));
    let who = placer(0.0, 60.0);
    place(&mut world, &who, "oak_stairs", top(p(0, -1, 0)));
    assert!(get_bool(world.state(p(0, 0, 0)), "waterlogged"));
    place(&mut world, &who, "oak_stairs", top(p(2, -1, 0)));
    assert!(!get_bool(world.state(p(2, 0, 0)), "waterlogged"));
    // A shape update of a waterlogged block schedules a water tick (recorded, D9).
    assert!(!has_scheduled_tick(
        &world,
        TickKind::Fluid,
        p(0, 0, 0),
        crate::fluids::WATER
    ));
    world.set_block_default(p(0, 0, 1), s("stone"), UpdateFlags::ALL);
    assert!(has_scheduled_tick(
        &world,
        TickKind::Fluid,
        p(0, 0, 0),
        crate::fluids::WATER
    ));
}

#[test]
fn capture_replay_order_and_sound_at_clicked_pos() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = placer(180.0, 60.0);
    let clicked = p(0, -1, 0);
    place(&mut world, &who, "oak_door", top(clicked));
    // Captured in first-write order (the lower half, then the upper half from
    // `setPlacedBy`) and replayed in that order: one client update each.
    assert_eq!(world.changed(), [p(0, 0, 0), p(0, 1, 0)]);
    let sounds: Vec<&WorldEvent> = world
        .context()
        .events
        .events()
        .iter()
        .filter(|e| matches!(e, WorldEvent::Sound { .. }))
        .collect();
    let [
        WorldEvent::Sound {
            pos,
            volume,
            pitch,
            except,
            ..
        },
    ] = sounds.as_slice()
    else {
        panic!("one place sound, got {sounds:?}")
    };
    // At the clicked block's centre, not the placed block's, and not for the placer.
    assert_eq!(*pos, [0.5, -0.5, 0.5]);
    assert_eq!(*except, Some(7));
    let wood = plank_data::physics::state(s("oak_door"))
        .unwrap()
        .sound_type();
    assert_eq!(*volume, f32::midpoint(wood.volume, 1.0));
    assert_eq!(*pitch, wood.pitch * 0.8);

    // Falling blocks get their fall tick from the replayed `onPlace`.
    place(&mut world, &who, "sand", top(p(2, -1, 0)));
    assert!(has_scheduled_tick(
        &world,
        TickKind::Block,
        p(2, 0, 0),
        crate::world::block_id(s("sand"))
    ));

    // A sign opens the editor for the placer, front side, and its block entity carries
    // vanilla's saved keys.
    let mut stack = ItemStack::of(ItemId::from_name("oak_sign").unwrap(), 1);
    let mut signs = SignEditors::new();
    let survival = Placer {
        mode: GameMode::Survival,
        ..who.clone()
    };
    let placed = place_block_item(
        &mut world,
        &survival,
        Hand::Main,
        &mut stack,
        top(p(-2, -1, 0)),
        &mut signs,
        true,
    );
    assert_eq!(
        placed.replies,
        [UseReply::OpenSignEditor {
            pos: p(-2, 0, 0),
            front: true
        }]
    );
    assert_eq!(signs.editor(p(-2, 0, 0)), Some(0xAB));
    assert!(stack.is_empty(), "survival consumes the sign");
    let entity = world.block_entity(p(-2, 0, 0)).unwrap();
    let keys: Vec<&str> = entity.nbt.iter().map(|(k, _)| k).collect();
    assert_eq!(
        keys,
        ["front_text", "back_text", "is_waxed", "id", "x", "y", "z"]
    );
}

/// Runs `f` with a use context for `who` and no container hook.
fn with_context<T>(
    who: &Placer,
    f: impl FnOnce(&mut crate::interaction::use_on::UseContext<'_, '_>) -> T,
) -> T {
    let mut signs = SignEditors::new();
    let mut random = crate::loot::random::LegacyRandom::new(1);
    let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let mut context = crate::interaction::use_on::UseContext {
        placer: who,
        signs: &mut signs,
        random: &mut random,
        containers: &mut hook,
    };
    f(&mut context)
}

#[test]
fn lily_pad_on_the_water_in_view_places_with_a_swing_and_no_sound() {
    use crate::interaction::use_on::{SwingSource, use_item};
    // Looking south and down from (0.5, 1.62, 3.5): the ray meets the water at z 4.4.
    let mut world = MemoryWorld::new();
    world.put(p(0, -1, 4), s("water"));
    let who = Placer {
        mode: GameMode::Survival,
        ..placer(0.0, 60.0)
    };
    let mut stack = ItemStack::of(ItemId::from_name("lily_pad").unwrap(), 2);
    let outcome = with_context(&who, |context| {
        use_item(&mut world, context, Hand::Main, &mut stack, 4.5)
    });
    // `BlockItem.useOn`'s `SUCCESS`: a predicted swing for the trackers; Paper plays the
    // place sound only from `ItemStack.useOn`'s replay, so none here.
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(world.state(p(0, 0, 4)), s("lily_pad"));
    assert_eq!(stack.count(), 1);
    assert!(
        !world
            .context()
            .events
            .events()
            .iter()
            .any(|e| matches!(e, WorldEvent::Sound { .. }))
    );
}

#[test]
fn a_spectator_click_on_a_block_without_a_menu_resends_the_held_slot() {
    use crate::interaction::use_on::{SwingSource, use_item_on};
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(0, -1, 1), s("nether_portal"));
    let who = Placer {
        mode: GameMode::Spectator,
        ..placer(0.0, 60.0)
    };
    let click = |world: &mut MemoryWorld, item: &str, count: i32, at: BlockPos| {
        let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
        with_context(&who, |context| {
            use_item_on(
                world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(at),
            )
        })
    };
    // Paper's cancelled block interaction: a predicted success and the held slot resent.
    let outcome = click(&mut world, "stone", 64, p(0, -1, 0));
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(
        outcome.replies,
        [UseReply::ResyncHeldSlot {
            hand: Hand::Main,
            all: false
        }]
    );
    assert_eq!(world.state(p(0, 0, 0)), 0, "nothing placed");
    // A bucket (the client predicts picking up fluids) resends the whole menu.
    let outcome = click(&mut world, "bucket", 2, p(0, -1, 0));
    assert_eq!(
        outcome.replies,
        [UseReply::ResyncHeldSlot {
            hand: Hand::Main,
            all: true
        }]
    );
    // Portals are not cancelled: a plain pass.
    let outcome = click(&mut world, "stone", 64, p(0, -1, 1));
    assert_eq!(outcome.result, InteractionResult::Pass);
    assert!(outcome.replies.is_empty());
}
