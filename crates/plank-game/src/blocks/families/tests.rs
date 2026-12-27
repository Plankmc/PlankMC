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
    // M11d MC: detector rails now belong to the rail family.
    assert_eq!(family(s("detector_rail")), Family::Rail);
    // M10 (design D46): big dripleaf has its family.
    assert_eq!(family(s("big_dripleaf")), Family::BigDripleaf);
    assert_eq!(family(s("big_dripleaf_stem")), Family::BigDripleaf);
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

/// MV-B2: a wall reads the outline shape of a `#wall_side_shape_override` block above it
/// (the honey block) in 26.4; 26.3 reads its collision shape.
#[test]
fn mv_b2_wall_side_shape_reads_honey_outline_in_26_4() {
    use plank_data::{GameVersion, game_data};

    fn wall_with_honey() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        floor(&mut world);
        world.put(p(0, 0, -1), s("cobblestone_wall"));
        world.put(p(0, 0, 1), s("cobblestone_wall"));
        place(
            &mut world,
            &placer(0.0, 60.0),
            "cobblestone_wall",
            top(p(0, -1, 0)),
        );
        world.set_block_default(p(0, 1, 0), s("honey_block"), UpdateFlags::ALL);
        world
    }

    let world = wall_with_honey();
    let wall = world.state(p(0, 0, 0));
    assert_eq!(get(wall, "north"), Some("low"), "26.3: the collision shape");
    game_data::with_version(GameVersion::V26_4, || {
        let world = wall_with_honey();
        let wall = world.state(p(0, 0, 0));
        assert_eq!(get(wall, "north"), Some("tall"), "26.4: the outline shape");
        assert_eq!(get(wall, "south"), Some("tall"));
    });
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
    // vanilla's saved keys (with the empty `components` every block entity saves, M9b D23).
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
        [
            "front_text",
            "back_text",
            "is_waxed",
            "components",
            "id",
            "x",
            "y",
            "z"
        ]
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
        luck: 0.0,
        fall_flying: false,
        placer: who,
        signs: &mut signs,
        random: &mut random,
        containers: &mut hook,
        hotbar: None,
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

// --- M9b plant families, speleothems and coral schedules (package FA) -------------------

mod m9b {
    use std::collections::BTreeSet;

    use plank_types::BlockPos;

    use super::{hit, p, place, placer, s, sw, top};
    use crate::blocks::families::state::{get, get_bool, get_int, name, same_block};
    use crate::blocks::families::{self, DEFERRED, Family, coral, family};
    use crate::interaction::place_context::{Hit, Placer};
    use crate::interaction::use_on::InteractionResult;
    use crate::loot::random::RandomSource;
    use crate::world::events::WorldEvent;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::{TickKind, has_scheduled_tick};
    use crate::world::{BlockWorld, Direction, Environment, block_id};

    /// A creative player looking south and down.
    fn down() -> Placer {
        placer(0.0, 60.0)
    }

    /// A creative player looking south and up.
    fn up() -> Placer {
        placer(0.0, -60.0)
    }

    /// The bottom face of `pos`, clicked in its centre.
    fn bottom(pos: BlockPos) -> Hit {
        hit(pos, Direction::Down, [0.5, 0.0, 0.5])
    }

    /// A stone floor at y −1 over x and z in `-r..=r`.
    fn stone_floor(world: &mut MemoryWorld, r: i32) {
        for x in -r..=r {
            for z in -r..=r {
                world.put(p(x, -1, z), s("stone"));
            }
        }
    }

    /// The delay of the pending block tick of `state`'s block at `pos`.
    fn tick_delay(world: &MemoryWorld, pos: BlockPos, state: u16) -> Option<i64> {
        let kind = block_id(state);
        world
            .ticks(pos)?
            .blocks
            .scheduled()
            .iter()
            .find(|tick| tick.pos == pos && tick.kind == kind)
            .map(|tick| tick.trigger_tick - world.game_time())
    }

    /// Whether the outbox holds drops of the block at `pos` (taking every event out).
    fn dropped(world: &mut MemoryWorld, pos: BlockPos) -> bool {
        let events: Vec<WorldEvent> = world.context().events.drain().collect();
        events
            .iter()
            .any(|e| matches!(e, WorldEvent::DropResources { pos: at, .. } if *at == pos))
    }

    fn age(state: u16) -> i32 {
        get_int(state, "age").unwrap()
    }

    #[test]
    fn deferred_only_m10_m11() {
        // Every probe class is mapped since v1 (the last one, potent sulfur, follows the water
        // above and the geyser below).
        assert!(DEFERRED.is_empty());
        assert_eq!(family(s("potent_sulfur")), Family::PotentSulfur);
        // M11c2 SC: the sensors and the shrieker place waterlogged (the calibrated one with
        // its facing).
        assert_eq!(family(s("sculk_sensor")), Family::Waterlogged);
        assert_eq!(family(s("sculk_shrieker")), Family::Waterlogged);
        assert_eq!(
            family(s("calibrated_sculk_sensor")),
            Family::Facing(crate::blocks::families::FacingRule::Horizontal)
        );
        for (block, expected) in [
            ("bamboo", Family::Bamboo),
            ("bamboo_sapling", Family::BambooSapling),
            ("twisting_vines", Family::GrowingHead),
            ("weeping_vines", Family::GrowingHead),
            ("cave_vines", Family::GrowingHead),
            ("twisting_vines_plant", Family::GrowingBody),
            ("cave_vines_plant", Family::GrowingBody),
            ("pitcher_crop", Family::PitcherCrop),
            ("attached_pumpkin_stem", Family::AttachedStem),
            ("mangrove_propagule", Family::Propagule),
            ("small_dripleaf", Family::SmallDripleaf),
            ("pale_hanging_moss", Family::HangingMoss),
            ("pale_moss_carpet", Family::MossyCarpet),
            ("shelf_mushroom", Family::ShelfMushroom),
            ("brown_mushroom", Family::Mushroom),
            ("dried_ghast", Family::DriedGhast),
            ("pointed_dripstone", Family::Speleothem),
            ("sulfur_spike", Family::Speleothem),
            ("fire", Family::Fire),
            ("soul_fire", Family::Fire),
            ("nether_portal", Family::NetherPortal),
            ("activator_rail", Family::Rail),
            ("daylight_detector", Family::DaylightDetector),
            ("oak_shelf", Family::Shelf),
        ] {
            assert_eq!(family(s(block)), expected, "{block}");
        }
    }

    #[test]
    fn bamboo_placement_and_survival() {
        let mut world = MemoryWorld::new();
        let who = down();
        for x in [0, 2, 4, 6, 8, 10, 12] {
            world.put(p(x, -1, 0), s("dirt"));
        }
        let bamboo = |a: &str| sw("bamboo", &[("age", a), ("leaves", "none"), ("stage", "0")]);
        // On soil the bamboo item places a sapling; on the sapling a thin stalk, and the
        // sapling turns into bamboo under it.
        place(&mut world, &who, "bamboo", top(p(0, -1, 0)));
        assert_eq!(world.state(p(0, 0, 0)), s("bamboo_sapling"));
        place(&mut world, &who, "bamboo", top(p(0, 0, 0)));
        assert_eq!(world.state(p(0, 1, 0)), bamboo("0"));
        assert_eq!(world.state(p(0, 0, 0)), s("bamboo"));
        // On a thick stalk a thick one; on soil under a stalk, as thick as that stalk.
        world.put(p(2, 0, 0), bamboo("1"));
        place(&mut world, &who, "bamboo", top(p(2, 0, 0)));
        assert_eq!(world.state(p(2, 1, 0)), bamboo("1"));
        world.put(p(4, 1, 0), bamboo("1"));
        place(&mut world, &who, "bamboo", top(p(4, -1, 0)));
        assert_eq!(world.state(p(4, 0, 0)), bamboo("1"));
        // Not on stone, not into water.
        world.put(p(14, -1, 0), s("stone"));
        let refused = place(&mut world, &who, "bamboo", top(p(14, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        world.put(p(6, 0, 0), s("water"));
        let refused = place(&mut world, &who, "bamboo", top(p(6, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        assert_eq!(world.state(p(6, 0, 0)), s("water"));
        // A thin stalk under a thicker one thickens.
        world.put(p(8, 0, 0), bamboo("0"));
        world.set_block_default(p(8, 1, 0), bamboo("1"), UpdateFlags::ALL);
        assert_eq!(world.state(p(8, 0, 0)), bamboo("1"));

        // A sapling without soil goes at once (with drops), without a tick.
        world.put(p(10, 0, 0), s("bamboo_sapling"));
        world.context().events.drain();
        world.set_block_default(p(10, -1, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(10, 0, 0)), 0);
        assert!(dropped(&mut world, p(10, 0, 0)));
        // A stalk without soil schedules a tick of delay 1 that destroys it with drops; the
        // stalk above follows a tick later.
        world.put(p(12, 0, 0), bamboo("0"));
        world.put(p(12, 1, 0), bamboo("0"));
        world.set_block_default(p(12, -1, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(12, 0, 0)), bamboo("0"), "not at once");
        assert_eq!(tick_delay(&world, p(12, 0, 0), s("bamboo")), Some(1));
        world.context().events.drain();
        world.step(1);
        assert_eq!(world.state(p(12, 0, 0)), 0);
        assert!(dropped(&mut world, p(12, 0, 0)));
        assert_eq!(world.state(p(12, 1, 0)), bamboo("0"));
        world.step(1);
        assert_eq!(world.state(p(12, 1, 0)), 0);
    }

    #[test]
    fn growing_heads_random_age() {
        let mut world = MemoryWorld::new();
        let who = down();
        // A placed head takes the next `nextInt(25)` of the level random, which advances.
        let mut ages = BTreeSet::new();
        for i in 0..400 {
            let at = p((i % 20) * 2, -1, (i / 20) * 2);
            world.put(at, s("stone"));
            let before = world.context_ref().random.clone();
            let expected = before.clone().next_int_bounded(25);
            place(&mut world, &who, "twisting_vines", top(at));
            let head = world.state(p(at.x, 0, at.z));
            assert_eq!(name(head), "minecraft:twisting_vines");
            assert_eq!(age(head), expected);
            assert_ne!(
                world.context_ref().random,
                before,
                "the level random advanced"
            );
            ages.insert(age(head));
        }
        assert_eq!(ages, (0..25).collect::<BTreeSet<i32>>(), "every age 0..=24");

        // Kelp and cave vines (glow berries) too.
        world.put(p(0, -1, 50), s("sand"));
        world.put(p(0, 0, 50), s("water"));
        let expected = world.context_ref().random.clone().next_int_bounded(25);
        place(&mut world, &who, "kelp", top(p(0, -1, 50)));
        let kelp = world.state(p(0, 0, 50));
        assert_eq!(name(kelp), "minecraft:kelp");
        assert_eq!(age(kelp), expected);
        world.put(p(2, 10, 50), s("stone"));
        let expected = world.context_ref().random.clone().next_int_bounded(25);
        place(&mut world, &up(), "glow_berries", bottom(p(2, 10, 50)));
        let head = world.state(p(2, 9, 50));
        assert_eq!(name(head), "minecraft:cave_vines");
        assert_eq!(age(head), expected);
        assert!(!get_bool(head, "berries"));

        // In front of its own plant it is a body, and the level random stays.
        world.put(p(4, 10, 50), s("stone"));
        world.put(p(4, 8, 50), s("weeping_vines"));
        let before = world.context_ref().random.clone();
        place(&mut world, &up(), "weeping_vines", bottom(p(4, 10, 50)));
        assert_eq!(world.state(p(4, 9, 50)), s("weeping_vines_plant"));
        assert_eq!(
            world.state(p(4, 8, 50)),
            s("weeping_vines"),
            "still the head"
        );
        assert_eq!(world.context_ref().random, before);

        // A body whose head goes becomes a head with an age from the level random; cave
        // vines keep their berries.
        let expected = world.context_ref().random.clone().next_int_bounded(25);
        world.set_block_default(p(4, 8, 50), 0, UpdateFlags::ALL);
        let head = world.state(p(4, 9, 50));
        assert_eq!(name(head), "minecraft:weeping_vines");
        assert_eq!(age(head), expected);
        world.put(p(6, 10, 50), s("stone"));
        world.put(p(6, 9, 50), sw("cave_vines_plant", &[("berries", "true")]));
        world.put(p(6, 8, 50), s("cave_vines"));
        let expected = world.context_ref().random.clone().next_int_bounded(25);
        world.set_block_default(p(6, 8, 50), 0, UpdateFlags::ALL);
        let head = world.state(p(6, 9, 50));
        assert_eq!(name(head), "minecraft:cave_vines");
        assert_eq!(age(head), expected);
        assert!(get_bool(head, "berries"));
        // A head that gets a new head in front becomes a body with its berries.
        place(&mut world, &up(), "glow_berries", bottom(p(6, 9, 50)));
        assert_eq!(
            world.state(p(6, 9, 50)),
            sw("cave_vines_plant", &[("berries", "true")])
        );
        assert_eq!(name(world.state(p(6, 8, 50))), "minecraft:cave_vines");
    }

    #[test]
    fn vine_bodies_survival_tick() {
        let mut world = MemoryWorld::new();
        // Weeping vines hanging from stone: two bodies and a head.
        world.put(p(0, 5, 0), s("stone"));
        world.put(p(0, 4, 0), s("weeping_vines_plant"));
        world.put(p(0, 3, 0), s("weeping_vines_plant"));
        world.put(p(0, 2, 0), s("weeping_vines"));
        // A supported body schedules nothing on a shape update from the side.
        world.set_block_default(p(1, 4, 0), s("stone"), UpdateFlags::ALL);
        let body = s("weeping_vines_plant");
        assert_eq!(tick_delay(&world, p(0, 4, 0), body), None);
        // Without its support the top body schedules a tick of delay 1 and stays until then.
        world.set_block_default(p(0, 5, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(0, 4, 0)), body);
        assert_eq!(tick_delay(&world, p(0, 4, 0), body), Some(1));
        world.context().events.drain();
        // Each tick destroys one block (with drops), whose removal schedules the next.
        world.step(1);
        assert_eq!(world.state(p(0, 4, 0)), 0);
        assert!(dropped(&mut world, p(0, 4, 0)));
        assert_eq!(world.state(p(0, 3, 0)), body);
        world.step(1);
        assert_eq!(world.state(p(0, 3, 0)), 0);
        assert_eq!(world.state(p(0, 2, 0)), s("weeping_vines"));
        world.step(1);
        assert_eq!(world.state(p(0, 2, 0)), 0);

        // Twisting vines grow up: the floor holds them.
        world.put(p(5, 0, 0), s("stone"));
        world.put(p(5, 1, 0), s("twisting_vines_plant"));
        world.put(p(5, 2, 0), s("twisting_vines"));
        assert!(families::can_survive(
            &world,
            s("twisting_vines_plant"),
            p(5, 1, 0)
        ));
        assert!(families::can_survive(
            &world,
            s("twisting_vines"),
            p(5, 2, 0)
        ));
        assert!(!families::can_survive(
            &world,
            s("twisting_vines"),
            p(7, 2, 0)
        ));
        world.set_block_default(p(5, 0, 0), 0, UpdateFlags::ALL);
        let body = s("twisting_vines_plant");
        assert_eq!(tick_delay(&world, p(5, 1, 0), body), Some(1));
        world.step(1);
        assert_eq!(world.state(p(5, 1, 0)), 0);
        world.step(1);
        assert_eq!(world.state(p(5, 2, 0)), 0);
        // A tick on a supported plant does nothing.
        world.put(p(9, 0, 0), s("stone"));
        world.put(p(9, 1, 0), s("twisting_vines"));
        families::growth_plants::tick(&mut world, s("twisting_vines"), p(9, 1, 0));
        assert_eq!(world.state(p(9, 1, 0)), s("twisting_vines"));
    }

    #[test]
    fn pitcher_halves() {
        let mut world = MemoryWorld::new();
        let who = down();
        for x in [0, 2, 4, 6, 8, 10] {
            world.put(p(x, -1, 0), s("farmland"));
        }
        let crop = |a: &str, half: &str| sw("pitcher_crop", &[("age", a), ("half", half)]);
        // The pod places the lower half at age 0, alone.
        place(&mut world, &who, "pitcher_pod", top(p(0, -1, 0)));
        assert_eq!(world.state(p(0, 0, 0)), crop("0", "lower"));
        assert_eq!(world.state(p(0, 1, 0)), 0);
        // Not in raw light below 8, nor off farmland.
        world.set_sky_light(p(2, 0, 0), 7);
        let refused = place(&mut world, &who, "pitcher_pod", top(p(2, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        world.set_sky_light(p(2, 0, 0), 8);
        place(&mut world, &who, "pitcher_pod", top(p(2, -1, 0)));
        assert_eq!(world.state(p(2, 0, 0)), crop("0", "lower"));
        world.put(p(12, -1, 0), s("dirt"));
        let refused = place(&mut world, &who, "pitcher_pod", top(p(12, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);

        // From age 3 the halves follow each other.
        world.put(p(4, 0, 0), crop("3", "lower"));
        world.put(p(4, 1, 0), crop("3", "upper"));
        world.set_block_default(p(4, 1, 0), 0, UpdateFlags::ALL);
        assert_eq!(
            world.state(p(4, 0, 0)),
            0,
            "the lower half goes with the upper"
        );
        world.put(p(6, 0, 0), crop("4", "lower"));
        world.put(p(6, 1, 0), crop("4", "upper"));
        world.set_block_default(p(6, -1, 0), s("dirt"), UpdateFlags::ALL);
        assert_eq!(world.state(p(6, 0, 0)), 0, "off farmland");
        assert_eq!(world.state(p(6, 1, 0)), 0, "and the upper half with it");
        // A young crop in the dark stays until a shape update, then goes.
        world.put(p(8, 0, 0), crop("1", "lower"));
        world.set_sky_light(p(8, 0, 0), 0);
        world.step(2);
        assert_eq!(world.state(p(8, 0, 0)), crop("1", "lower"));
        world.set_block_default(p(9, 0, 0), s("stone"), UpdateFlags::ALL);
        assert_eq!(world.state(p(8, 0, 0)), 0);
        // In light it stays.
        world.put(p(10, 0, 0), crop("2", "lower"));
        world.set_block_default(p(11, 0, 0), s("stone"), UpdateFlags::ALL);
        assert_eq!(world.state(p(10, 0, 0)), crop("2", "lower"));
    }

    #[test]
    fn attached_stem_reverts() {
        let mut world = MemoryWorld::new();
        for x in [0, 4, 8] {
            world.put(p(x, -1, 0), s("farmland"));
        }
        let stem7 = |stem: &str| sw(stem, &[("age", "7")]);
        // The fruit goes: back to the stem at age 7.
        let attached = sw("attached_pumpkin_stem", &[("facing", "east")]);
        world.put(p(0, 0, 0), attached);
        world.put(p(1, 0, 0), s("pumpkin"));
        world.set_block_default(p(-1, 0, 0), s("stone"), UpdateFlags::ALL);
        assert_eq!(
            world.state(p(0, 0, 0)),
            attached,
            "another side changes nothing"
        );
        world.set_block_default(p(1, 0, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(0, 0, 0)), stem7("pumpkin_stem"));
        // Another block in place of the fruit counts as no fruit.
        let attached = sw("attached_melon_stem", &[("facing", "north")]);
        world.put(p(4, 0, 0), attached);
        world.put(p(4, 0, -1), s("melon"));
        world.set_block_default(p(4, 0, -1), s("pumpkin"), UpdateFlags::ALL);
        assert_eq!(world.state(p(4, 0, 0)), stem7("melon_stem"));
        // Off its soil it goes.
        world.put(
            p(8, 0, 0),
            sw("attached_pumpkin_stem", &[("facing", "west")]),
        );
        world.put(p(7, 0, 0), s("pumpkin"));
        world.set_block_default(p(8, -1, 0), s("dirt"), UpdateFlags::ALL);
        assert_eq!(world.state(p(8, 0, 0)), 0);
    }

    #[test]
    fn propagule_hanging_planted() {
        let mut world = MemoryWorld::new();
        let who = down();
        world.put(p(0, -1, 0), s("mud"));
        world.put(p(2, -1, 0), s("mud"));
        world.put(p(2, 0, 0), s("water"));
        world.put(p(4, -1, 0), s("stone"));
        let propagule = |hanging: &str, a: &str, wet: &str| {
            sw(
                "mangrove_propagule",
                &[
                    ("age", a),
                    ("hanging", hanging),
                    ("stage", "0"),
                    ("waterlogged", wet),
                ],
            )
        };
        // Planted at age 4, waterlogged in a water source; not on stone.
        place(&mut world, &who, "mangrove_propagule", top(p(0, -1, 0)));
        assert_eq!(world.state(p(0, 0, 0)), propagule("false", "4", "false"));
        place(&mut world, &who, "mangrove_propagule", top(p(2, -1, 0)));
        assert_eq!(world.state(p(2, 0, 0)), propagule("false", "4", "true"));
        let refused = place(&mut world, &who, "mangrove_propagule", top(p(4, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        // A hanging one hangs from mangrove leaves.
        let hanging = propagule("true", "0", "false");
        assert!(!families::can_survive(&world, hanging, p(6, 4, 0)));
        world.put(p(6, 5, 0), s("mangrove_leaves"));
        world.put(p(6, 4, 0), hanging);
        assert!(families::can_survive(&world, hanging, p(6, 4, 0)));
        assert!(
            !families::can_survive(&world, hanging, p(0, 0, 0)),
            "not on mud"
        );
        // Without its support either one goes at once, with no tick; a waterlogged one leaves
        // its water.
        world.set_block_default(p(6, 5, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(6, 4, 0)), 0);
        world.set_block_default(p(0, -1, 0), s("stone"), UpdateFlags::ALL);
        assert_eq!(world.state(p(0, 0, 0)), 0);
        world.set_block_default(p(2, -1, 0), s("stone"), UpdateFlags::ALL);
        assert_eq!(world.state(p(2, 0, 0)), s("water"));
        let kind = block_id(s("mangrove_propagule"));
        for at in [p(6, 4, 0), p(0, 0, 0), p(2, 0, 0)] {
            assert!(!has_scheduled_tick(&world, TickKind::Block, at, kind));
        }
    }

    #[test]
    fn crop_light_survival_at_placement_only() {
        let mut world = MemoryWorld::new();
        let who = down();
        for x in [0, 2, 4, 6] {
            world.put(p(x, -1, 0), s("farmland"));
        }
        // Raw light 7 refuses the seeds, 8 takes them.
        world.set_sky_light(p(0, 0, 0), 7);
        let refused = place(&mut world, &who, "wheat_seeds", top(p(0, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        assert_eq!(world.state(p(0, 0, 0)), 0);
        world.set_sky_light(p(2, 0, 0), 8);
        place(&mut world, &who, "wheat_seeds", top(p(2, -1, 0)));
        assert_eq!(world.state(p(2, 0, 0)), s("wheat"));
        // Block light counts, and the sky's darkening does not (raw light without it).
        world.set_sky_light(p(4, 0, 0), 0);
        world.set_block_light(p(4, 0, 0), 8);
        place(&mut world, &who, "carrot", top(p(4, -1, 0)));
        assert_eq!(world.state(p(4, 0, 0)), s("carrots"));
        world.set_environment(Environment {
            sky_darken: 11,
            ..Environment::default()
        });
        world.set_sky_light(p(6, 0, 0), 9);
        place(&mut world, &who, "wheat_seeds", top(p(6, -1, 0)));
        assert_eq!(world.state(p(6, 0, 0)), s("wheat"));

        // Darkness alone never removes a crop; the next shape update does.
        world.set_sky_light(p(2, 0, 0), 0);
        world.step(5);
        assert_eq!(world.state(p(2, 0, 0)), s("wheat"));
        world.context().events.drain();
        world.set_block_default(p(2, 0, 1), s("stone"), UpdateFlags::ALL);
        assert_eq!(world.state(p(2, 0, 0)), 0);
        assert!(dropped(&mut world, p(2, 0, 0)));

        // Every crop class reads the light; stems and berry bushes do not.
        for crop in [
            "wheat",
            "carrots",
            "potatoes",
            "beetroots",
            "torchflower_crop",
        ] {
            assert!(
                !families::can_survive(&world, s(crop), p(2, 0, 0)),
                "{crop}"
            );
            assert!(families::can_survive(&world, s(crop), p(4, 0, 0)), "{crop}");
        }
        for plant in ["pumpkin_stem", "melon_stem"] {
            assert!(
                families::can_survive(&world, s(plant), p(2, 0, 0)),
                "{plant}"
            );
        }
        world.put(p(8, -1, 0), s("dirt"));
        world.set_sky_light(p(8, 0, 0), 0);
        assert!(families::can_survive(
            &world,
            s("sweet_berry_bush"),
            p(8, 0, 0)
        ));
    }

    #[test]
    fn mushroom_light_survival() {
        let mut world = MemoryWorld::new();
        let who = down();
        for x in [0, 2, 4, 6, 8, 10] {
            world.put(p(x, -1, 0), s("stone"));
        }
        // A chunk without light data reads full sky light: too bright on stone.
        let refused = place(&mut world, &who, "brown_mushroom", top(p(0, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        // Raw light 12 takes it, 13 refuses it (block light included).
        world.set_sky_light(p(2, 0, 0), 12);
        place(&mut world, &who, "brown_mushroom", top(p(2, -1, 0)));
        assert_eq!(world.state(p(2, 0, 0)), s("brown_mushroom"));
        world.set_sky_light(p(4, 0, 0), 13);
        let refused = place(&mut world, &who, "red_mushroom", top(p(4, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        world.set_sky_light(p(6, 0, 0), 0);
        world.set_block_light(p(6, 0, 0), 13);
        let refused = place(&mut world, &who, "red_mushroom", top(p(6, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        // Mycelium (and podzol, nylium) overrides the light; glass is no soil even in the
        // dark (not a solid render block).
        world.put(p(8, -1, 0), s("mycelium"));
        place(&mut world, &who, "red_mushroom", top(p(8, -1, 0)));
        assert_eq!(world.state(p(8, 0, 0)), s("red_mushroom"));
        world.put(p(10, -1, 0), s("glass"));
        world.set_sky_light(p(10, 0, 0), 0);
        let refused = place(&mut world, &who, "red_mushroom", top(p(10, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        // Bright light alone does not remove a mushroom; the next shape update does.
        world.set_sky_light(p(2, 0, 0), 15);
        world.step(2);
        assert_eq!(world.state(p(2, 0, 0)), s("brown_mushroom"));
        world.set_block_default(p(2, 0, 1), s("stone"), UpdateFlags::ALL);
        assert_eq!(world.state(p(2, 0, 0)), 0);
        // 26.4 reads the sturdy up face of the block below, so glass (a full collision cube
        // that is not a solid render block) takes a mushroom in the dark.
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            world.put(p(10, -1, 0), s("glass"));
            world.set_sky_light(p(10, 0, 0), 0);
            place(&mut world, &who, "red_mushroom", top(p(10, -1, 0)));
            assert_eq!(world.state(p(10, 0, 0)), s("red_mushroom"));
            // A top slab (no solid render shape, a full top face) also supports it.
            world.put(p(12, -1, 0), sw("stone_slab", &[("type", "top")]));
            world.set_sky_light(p(12, 0, 0), 0);
            place(&mut world, &who, "brown_mushroom", top(p(12, -1, 0)));
            assert_eq!(world.state(p(12, 0, 0)), s("brown_mushroom"));
        });
        // 26.4: survival is only the CENTER support, so full light does not refuse it and a
        // fence post or a wall top holds one (neither is a solid render block).
        let mut world = MemoryWorld::new();
        for soil in ["stone", "oak_fence", "cobblestone_wall"] {
            world.put(p(20, -1, 0), s(soil));
            assert!(
                !families::can_survive(&world, s("brown_mushroom"), p(20, 0, 0)),
                "26.3, {soil}"
            );
        }
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            for soil in ["stone", "oak_fence", "cobblestone_wall"] {
                world.put(p(20, -1, 0), s(soil));
                assert!(
                    families::can_survive(&world, s("brown_mushroom"), p(20, 0, 0)),
                    "26.4, {soil}"
                );
            }
        });
    }

    #[test]
    fn small_dripleaf_halves() {
        let mut world = MemoryWorld::new();
        // Looking north: the dripleaf faces south.
        let who = placer(180.0, 60.0);
        let leaf = |half: &str, wet: &str| {
            sw(
                "small_dripleaf",
                &[("facing", "south"), ("half", half), ("waterlogged", wet)],
            )
        };
        world.put(p(0, -1, 0), s("clay"));
        place(&mut world, &who, "small_dripleaf", top(p(0, -1, 0)));
        assert_eq!(world.state(p(0, 0, 0)), leaf("lower", "false"));
        assert_eq!(world.state(p(0, 1, 0)), leaf("upper", "false"));
        // The halves go together, at once.
        world.set_block_default(p(0, 1, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(0, 0, 0)), 0);
        // On dirt only in a water source; the upper half is waterlogged in water too.
        world.put(p(2, -1, 0), s("dirt"));
        let refused = place(&mut world, &who, "small_dripleaf", top(p(2, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        world.put(p(2, 0, 0), s("water"));
        place(&mut world, &who, "small_dripleaf", top(p(2, -1, 0)));
        assert_eq!(world.state(p(2, 0, 0)), leaf("lower", "true"));
        assert_eq!(world.state(p(2, 1, 0)), leaf("upper", "false"));
        world.put(p(4, -1, 0), s("dirt"));
        world.put(p(4, 0, 0), s("water"));
        world.put(p(4, 1, 0), s("water"));
        place(&mut world, &who, "small_dripleaf", top(p(4, -1, 0)));
        assert_eq!(world.state(p(4, 1, 0)), leaf("upper", "true"));
        // No room above: refused.
        world.put(p(6, -1, 0), s("clay"));
        world.put(p(6, 1, 0), s("stone"));
        let refused = place(&mut world, &who, "small_dripleaf", top(p(6, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        // Losing the soil takes the lower half (leaving its water) and then the upper one.
        world.set_block_default(p(2, -1, 0), s("stone"), UpdateFlags::ALL);
        assert_eq!(world.state(p(2, 0, 0)), s("water"));
        assert_eq!(world.state(p(2, 1, 0)), 0);
    }

    #[test]
    fn mossy_carpet_sides() {
        let mut world = MemoryWorld::new();
        let who = down();
        stone_floor(&mut world, 40);
        let carpet = |bottom: &str, north: &str| {
            sw(
                "pale_moss_carpet",
                &[
                    ("bottom", bottom),
                    ("east", "none"),
                    ("north", north),
                    ("south", "none"),
                    ("west", "none"),
                ],
            )
        };
        // Without walls: a plain base carpet, no topper and no draw from the level random.
        let before = world.context_ref().random.clone();
        place(&mut world, &who, "pale_moss_carpet", top(p(-30, -1, 0)));
        assert_eq!(world.state(p(-30, 0, 0)), carpet("true", "none"));
        assert_eq!(world.state(p(-30, 1, 0)), 0);
        assert_eq!(world.context_ref().random, before);
        // Against a two-high wall in the north: a low side, and a topper whose side is kept
        // on a coin flip of the level random (the base's side then turns tall).
        let mut outcomes = BTreeSet::new();
        let mut with_topper = None;
        for i in 0..12 {
            let x = i * 3;
            world.put(p(x, 0, -1), s("stone"));
            world.put(p(x, 1, -1), s("stone"));
            let keep = world.context_ref().random.clone().next(1) != 0;
            place(&mut world, &who, "pale_moss_carpet", top(p(x, -1, 0)));
            let (base, topper) = (world.state(p(x, 0, 0)), world.state(p(x, 1, 0)));
            if keep {
                assert_eq!(topper, carpet("false", "low"), "{i}");
                assert_eq!(base, carpet("true", "tall"), "{i}");
                with_topper = Some(x);
            } else {
                assert_eq!(topper, 0, "{i}");
                assert_eq!(base, carpet("true", "low"), "{i}");
            }
            outcomes.insert(keep);
        }
        assert_eq!(outcomes.len(), 2, "both coin sides seen");
        // The wall's top goes: the topper loses its only side and goes, the base's side
        // becomes low again; the wall's bottom goes: no side at all, the base stays.
        let x = with_topper.unwrap();
        world.set_block_default(p(x, 1, -1), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(x, 1, 0)), 0);
        assert_eq!(world.state(p(x, 0, 0)), carpet("true", "low"));
        world.set_block_default(p(x, 0, -1), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(x, 0, 0)), carpet("true", "none"));
        // A base carpet over air goes; a carpet without base needs a base carpet below.
        world.set_block_default(p(x, -1, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(x, 0, 0)), 0);
        let topper = carpet("false", "low");
        assert!(!families::can_survive(&world, topper, p(-30, 0, 1)));
        assert!(families::can_survive(&world, topper, p(-30, 1, 0)));
        // Bone meal's topper keeps every side.
        let x = 3 * 13;
        world.put(p(x, 0, 0), carpet("true", "low"));
        world.put(p(x, 0, -1), s("stone"));
        world.put(p(x, 1, -1), s("stone"));
        assert_eq!(
            families::growth_plants::mossy_carpet_topper(&world, p(x, 0, 0)),
            Some(topper)
        );
    }

    #[test]
    fn dripstone_thickness_and_merge() {
        let mut world = MemoryWorld::new();
        let thickness = |world: &MemoryWorld, pos: BlockPos| get(world.state(pos), "thickness");
        // A stalactite hung block by block from a ceiling: base, middle, frustum, tip.
        world.put(p(0, 5, 0), s("stone"));
        for y in (1..=4).rev() {
            place(
                &mut world,
                &up(),
                "pointed_dripstone",
                bottom(p(0, y + 1, 0)),
            );
        }
        let column: Vec<Option<&str>> = (1..=4)
            .rev()
            .map(|y| thickness(&world, p(0, y, 0)))
            .collect();
        assert_eq!(
            column,
            [Some("base"), Some("middle"), Some("frustum"), Some("tip")]
        );
        for y in 1..=4 {
            let tip = get(world.state(p(0, y, 0)), "vertical_direction");
            assert_eq!(tip, Some("down"));
        }

        // A stalactite tip over a stalagmite tip merges both; sneaking keeps them apart.
        world.put(p(5, -1, 0), s("stone"));
        world.put(p(5, 3, 0), s("stone"));
        place(&mut world, &down(), "pointed_dripstone", top(p(5, -1, 0)));
        place(&mut world, &down(), "pointed_dripstone", top(p(5, 0, 0)));
        assert_eq!(thickness(&world, p(5, 0, 0)), Some("frustum"));
        assert_eq!(thickness(&world, p(5, 1, 0)), Some("tip"));
        place(&mut world, &up(), "pointed_dripstone", bottom(p(5, 3, 0)));
        assert_eq!(thickness(&world, p(5, 2, 0)), Some("tip_merge"));
        assert_eq!(thickness(&world, p(5, 1, 0)), Some("tip_merge"));
        assert_eq!(thickness(&world, p(5, 0, 0)), Some("frustum"));
        world.put(p(8, -1, 0), s("stone"));
        world.put(p(8, 2, 0), s("stone"));
        place(&mut world, &down(), "pointed_dripstone", top(p(8, -1, 0)));
        let sneaking = Placer {
            secondary_use: true,
            ..up()
        };
        place(
            &mut world,
            &sneaking,
            "pointed_dripstone",
            bottom(p(8, 2, 0)),
        );
        assert_eq!(thickness(&world, p(8, 1, 0)), Some("tip"));
        assert_eq!(thickness(&world, p(8, 0, 0)), Some("tip"));

        // Looking down at a ceiling's bottom face still hangs a stalactite (only that side
        // holds); a block with nothing above or below takes none; a water source waterlogs.
        world.put(p(11, 3, 0), s("stone"));
        place(
            &mut world,
            &down(),
            "pointed_dripstone",
            bottom(p(11, 3, 0)),
        );
        let speleothem = |block: &str, tip: &str, wet: &str| {
            sw(
                block,
                &[
                    ("thickness", "tip"),
                    ("vertical_direction", tip),
                    ("waterlogged", wet),
                ],
            )
        };
        assert_eq!(
            world.state(p(11, 2, 0)),
            speleothem("pointed_dripstone", "down", "false")
        );
        world.put(p(14, 0, 0), s("stone"));
        let side = hit(p(14, 0, 0), Direction::East, [1.0, 0.5, 0.5]);
        let refused = place(&mut world, &down(), "pointed_dripstone", side);
        assert_eq!(refused.result, InteractionResult::Fail);
        world.put(p(17, -1, 0), s("stone"));
        world.put(p(17, 0, 0), s("water"));
        place(&mut world, &down(), "sulfur_spike", top(p(17, -1, 0)));
        assert_eq!(
            world.state(p(17, 0, 0)),
            speleothem("sulfur_spike", "up", "true")
        );
    }

    #[test]
    fn dripstone_unsupported_ticks() {
        let mut world = MemoryWorld::new();
        let thickness = |world: &MemoryWorld, pos: BlockPos| get(world.state(pos), "thickness");
        // An unsupported stalagmite breaks a tick later, with drops.
        world.put(p(20, -1, 0), s("stone"));
        place(&mut world, &down(), "pointed_dripstone", top(p(20, -1, 0)));
        let stalagmite = world.state(p(20, 0, 0));
        world.set_block_default(p(20, -1, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(20, 0, 0)), stalagmite);
        assert_eq!(tick_delay(&world, p(20, 0, 0), stalagmite), Some(1));
        world.context().events.drain();
        world.step(1);
        assert_eq!(world.state(p(20, 0, 0)), 0);
        assert!(dropped(&mut world, p(20, 0, 0)));
        // An unsupported stalactite schedules its fall in 2 ticks, ignores shape updates while
        // it waits, and falls at the tick (M10 D17). Still a tip, it ends the column: the one
        // below falls at its own tick 2 ticks later.
        world.put(p(23, 3, 0), s("stone"));
        place(&mut world, &up(), "pointed_dripstone", bottom(p(23, 3, 0)));
        let stalactite = world.state(p(23, 2, 0));
        world.set_block_default(p(23, 3, 0), 0, UpdateFlags::ALL);
        assert_eq!(tick_delay(&world, p(23, 2, 0), stalactite), Some(2));
        place(&mut world, &up(), "pointed_dripstone", bottom(p(23, 2, 0)));
        assert_eq!(thickness(&world, p(23, 1, 0)), Some("tip"));
        assert_eq!(world.state(p(23, 2, 0)), stalactite, "still a tip");
        world.step(2);
        assert_eq!(world.state(p(23, 2, 0)), 0);
        assert_eq!(tick_delay(&world, p(23, 2, 0), stalactite), None);
        let below = world.state(p(23, 1, 0));
        assert_eq!(tick_delay(&world, p(23, 1, 0), below), Some(2));
        world.step(2);
        assert_eq!(world.state(p(23, 1, 0)), 0);
    }

    #[test]
    fn coral_dry_schedules_60_99() {
        let mut world = MemoryWorld::new();
        let who = down();
        stone_floor(&mut world, 12);
        let delay = |world: &MemoryWorld, pos: BlockPos| tick_delay(world, pos, world.state(pos));
        // A dry coral block schedules at placement with 60 + nextInt(40) of the level random.
        let expected = 60 + world.context_ref().random.clone().next_int_bounded(40);
        place(&mut world, &who, "tube_coral_block", top(p(0, -1, 0)));
        assert_eq!(delay(&world, p(0, 0, 0)), Some(i64::from(expected)));
        // Beside water (flowing too) nothing.
        world.put(p(3, 0, 1), sw("water", &[("level", "3")]));
        place(&mut world, &who, "tube_coral_block", top(p(3, -1, 0)));
        assert_eq!(delay(&world, p(3, 0, 0)), None);
        // A `/setblock` coral block schedules nothing (no `onPlace`)...
        world.set_block_default(p(6, 0, 0), s("tube_coral_block"), UpdateFlags::ALL);
        assert_eq!(delay(&world, p(6, 0, 0)), None);
        // ...until a shape update finds it dry.
        world.set_block_default(p(7, 0, 0), s("stone"), UpdateFlags::ALL);
        let scheduled = delay(&world, p(6, 0, 0)).unwrap();
        assert!((60..100).contains(&scheduled));
        // Wet by a neighbour's water, a shape update schedules nothing.
        world.put(p(9, 0, 0), s("tube_coral_block"));
        world.put(p(9, 0, 1), s("water"));
        world.set_block_default(p(10, 0, 0), s("stone"), UpdateFlags::ALL);
        assert_eq!(delay(&world, p(9, 0, 0)), None);

        // Plants and fans schedule from `onPlace` while dry, not when waterlogged.
        let in_window = |d: Option<i64>| d.is_some_and(|d| (60..100).contains(&d));
        place(&mut world, &who, "tube_coral", top(p(0, -1, 4)));
        let dry = sw("tube_coral", &[("waterlogged", "false")]);
        assert_eq!(world.state(p(0, 0, 4)), dry);
        assert!(in_window(delay(&world, p(0, 0, 4))));
        world.put(p(3, 0, 4), s("water"));
        place(&mut world, &who, "tube_coral", top(p(3, -1, 4)));
        let wet = sw("tube_coral", &[("waterlogged", "true")]);
        assert_eq!(world.state(p(3, 0, 4)), wet);
        assert_eq!(delay(&world, p(3, 0, 4)), None);
        world.put(p(6, 0, 4), s("stone"));
        let wall_face = hit(p(6, 0, 4), Direction::South, [0.5, 0.5, 1.0]);
        place(&mut world, &placer(180.0, 0.0), "tube_coral_fan", wall_face);
        let fan = world.state(p(6, 0, 5));
        assert_eq!(name(fan), "minecraft:tube_coral_wall_fan");
        assert!(in_window(delay(&world, p(6, 0, 5))));
        // A waterlogged plant's shape update schedules nothing; dead corals never schedule.
        world.put(p(9, 0, 4), wet);
        world.set_block_default(p(10, 0, 4), s("stone"), UpdateFlags::ALL);
        assert_eq!(delay(&world, p(9, 0, 4)), None);
        place(&mut world, &who, "dead_tube_coral_block", top(p(0, -1, 8)));
        world.put(
            p(3, 0, 8),
            sw("dead_tube_coral", &[("waterlogged", "false")]),
        );
        world.set_block_default(p(4, 0, 8), s("stone"), UpdateFlags::ALL);
        world.set_block_default(p(1, 0, 8), s("stone"), UpdateFlags::ALL);
        assert_eq!(delay(&world, p(0, 0, 8)), None);
        assert_eq!(delay(&world, p(3, 0, 8)), None);

        // The delays cover 60..=99.
        let delays: Vec<i64> = (0..2000)
            .map(|i| {
                let at = p(i % 50, 40, i / 50);
                coral::schedule_death_if_dry(&mut world, dry, at);
                tick_delay(&world, at, dry).unwrap()
            })
            .collect();
        assert_eq!(delays.iter().min(), Some(&60));
        assert_eq!(delays.iter().max(), Some(&99));
        assert!(delays.iter().all(|d| (60..100).contains(d)));
        // A pending tick keeps its delay.
        let at = p(0, 40, 0);
        let first = tick_delay(&world, at, dry);
        coral::schedule_death_if_dry(&mut world, dry, at);
        assert_eq!(tick_delay(&world, at, dry), first);
    }

    #[test]
    fn hanging_moss_tip_and_survival_tick() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 5, 0), s("stone"));
        let moss = |tip: &str| sw("pale_hanging_moss", &[("tip", tip)]);
        place(&mut world, &up(), "pale_hanging_moss", bottom(p(0, 5, 0)));
        assert_eq!(world.state(p(0, 4, 0)), moss("true"));
        place(&mut world, &up(), "pale_hanging_moss", bottom(p(0, 4, 0)));
        assert_eq!(world.state(p(0, 4, 0)), moss("false"));
        assert_eq!(world.state(p(0, 3, 0)), moss("true"));
        // Under a face that is not full (a fence) it cannot hang.
        world.put(p(3, 5, 0), s("oak_fence"));
        let refused = place(&mut world, &up(), "pale_hanging_moss", bottom(p(3, 5, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        // Without its support a tick of delay 1 destroys it, then the moss below.
        world.set_block_default(p(0, 5, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(0, 4, 0)), moss("false"));
        assert_eq!(tick_delay(&world, p(0, 4, 0), moss("true")), Some(1));
        world.step(1);
        assert_eq!(world.state(p(0, 4, 0)), 0);
        assert_eq!(world.state(p(0, 3, 0)), moss("true"));
        world.step(1);
        assert_eq!(world.state(p(0, 3, 0)), 0);
    }

    #[test]
    fn shelf_mushroom_and_dried_ghast_placement() {
        let mut world = MemoryWorld::new();
        // Looking north at a wall's south face: the shelf faces south, held by the wall.
        let north = placer(180.0, 0.0);
        world.put(p(0, 0, 0), s("stone"));
        let wall_face = hit(p(0, 0, 0), Direction::South, [0.5, 0.5, 1.0]);
        place(&mut world, &north, "shelf_mushroom", wall_face);
        let shelf = sw("shelf_mushroom", &[("age", "0"), ("facing", "south")]);
        assert_eq!(world.state(p(0, 0, 1)), shelf);
        // Nothing holds it on top of a lone block.
        world.put(p(3, -1, 0), s("stone"));
        let refused = place(&mut world, &down(), "shelf_mushroom", top(p(3, -1, 0)));
        assert_eq!(refused.result, InteractionResult::Fail);
        // Its wall goes: so does it.
        world.set_block_default(p(0, 0, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(p(0, 0, 1)), 0);

        // A dried ghast faces the player, waterlogged in a water source, with its sound.
        world.put(p(6, -1, 0), s("stone"));
        world.put(p(8, -1, 0), s("stone"));
        world.put(p(8, 0, 0), s("water"));
        world.context().events.drain();
        place(&mut world, &north, "dried_ghast", top(p(6, -1, 0)));
        place(&mut world, &north, "dried_ghast", top(p(8, -1, 0)));
        let ghast = |wet: &str| {
            sw(
                "dried_ghast",
                &[
                    ("facing", "south"),
                    ("hydration", "0"),
                    ("waterlogged", wet),
                ],
            )
        };
        assert_eq!(world.state(p(6, 0, 0)), ghast("false"));
        assert_eq!(world.state(p(8, 0, 0)), ghast("true"));
        let sound = |name: &str| crate::blocks::sign::sound_id(name).unwrap();
        let sounds: Vec<(u32, Option<i32>)> = world
            .context()
            .events
            .drain()
            .filter_map(|e| match e {
                WorldEvent::Sound { sound, except, .. } => Some((sound, except)),
                _ => None,
            })
            .collect();
        let place_sound = sound("minecraft:block.dried_ghast.place");
        let water_sound = sound("minecraft:block.dried_ghast.place_in_water");
        assert!(sounds.contains(&(place_sound, None)));
        assert!(sounds.contains(&(water_sound, None)));
        assert!(same_block(world.state(p(8, 0, 0)), s("dried_ghast")));
    }
}

/// MV-B2: a wall hanging sign is checked for a support only at placement. Its shape update
/// keeps it when the block beside it goes, because `WallHangingSignBlock` does not override
/// `canSurvive` (always true there) and Plank used the placement rule as `canSurvive`.
#[test]
fn mv_b2_wall_hanging_sign_stays_when_its_support_goes() {
    use crate::blocks::shape_update::ShapeUpdate;

    let mut world = MemoryWorld::new();
    let pos = p(0, 0, 0);
    // Facing south, so it hangs on the east or west side.
    let sign = sw("oak_wall_hanging_sign", &[("facing", "south")]);
    world.put(pos, sign);
    // Placement still needs the attachment.
    assert!(!super::can_survive(&world, sign, pos));
    for (direction, neighbour) in [
        (Direction::East, p(1, 0, 0)),
        (Direction::West, p(-1, 0, 0)),
        (Direction::North, p(0, 0, -1)),
    ] {
        let kept = super::attach::update_shape(
            &mut world,
            &ShapeUpdate {
                pos,
                state: sign,
                direction,
                neighbor_pos: neighbour,
                neighbor_state: 0,
            },
        );
        assert_eq!(kept, sign, "{direction:?}");
    }
}

/// MV-B2: 26.3 also reschedules a leaf next to a log when it already holds distance 1; 26.4
/// only reschedules when the neighbour's distance differs from the stored one.
#[test]
fn mv_b2_leaves_update_shape_schedule_in_26_4() {
    use plank_data::{GameVersion, game_data};

    use crate::blocks::shape_update::ShapeUpdate;

    fn scheduled(leaf_distance: i32, neighbour: u16) -> bool {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        let leaf = sw("oak_leaves", &[("distance", &leaf_distance.to_string())]);
        world.put(pos, leaf);
        super::plants::update_shape(
            &mut world,
            &ShapeUpdate {
                pos,
                state: leaf,
                direction: Direction::East,
                neighbor_pos: p(1, 0, 0),
                neighbor_state: neighbour,
            },
        );
        has_scheduled_tick(&world, TickKind::Block, pos, crate::world::block_id(leaf))
    }

    let log = s("oak_log");
    let leaf_one = sw("oak_leaves", &[("distance", "1")]);
    // stored / from neighbour: 1/1 neither; 2/2 26.3 only; 4/1 both.
    assert!(!scheduled(1, log), "1/1: 26.3 no");
    assert!(scheduled(2, leaf_one), "2/2: 26.3 yes");
    assert!(scheduled(4, log), "4/1: both yes");
    game_data::with_version(GameVersion::V26_4, || {
        assert!(!scheduled(1, log), "1/1: 26.4 no");
        assert!(!scheduled(2, leaf_one), "2/2: 26.4 no");
        assert!(scheduled(4, log), "4/1: 26.4 yes");
    });
}

#[test]
fn a_sign_item_carries_its_text_into_the_placed_block_entity() {
    use plank_items::components::records::SignText;
    use plank_items::components::scalar::DyeColor;
    use plank_items::components::text::Text;
    use plank_items::{ComponentType, ComponentValue};
    plank_mojang::testing::install_registries().expect("official server jar");

    let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
        .and_then(|r| r.id_of("minecraft:sign"))
        .unwrap();
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:oak_sign").unwrap(), 1);
    let lines = |texts: [&str; 4]| texts.iter().map(|t| Text::literal(*t)).collect();
    stack.set(
        ComponentType::SIGN_TEXT_FRONT,
        ComponentValue::SignText(std::sync::Arc::new(SignText {
            messages: lines(["one", "two", "three", "four"]),
            filtered_messages: None,
            color: DyeColor::Red,
            has_glowing_text: true,
        })),
    );
    stack.set(ComponentType::WAXED, ComponentValue::Unit);
    let mut entity = super::block_entity::new_with_defaults(kind, 0, 64, 0).unwrap();
    super::block_entity::apply_components(&mut entity, &stack);
    let front = entity.nbt.compound("front_text").unwrap();
    assert_eq!(front.string("color"), Some("red"));
    assert_eq!(front.byte("has_glowing_text"), Some(1));
    assert_eq!(front.list("messages").map(<[_]>::len), Some(4));
    assert_eq!(entity.nbt.byte("is_waxed"), Some(1));
    // The back text keeps its default (empty) lines; nothing is left under `components`.
    assert!(entity.nbt.compound("back_text").is_some());
    assert!(
        entity
            .nbt
            .compound("components")
            .is_none_or(plank_nbt::Compound::is_empty)
    );
}

/// A fresh command block entity saves every `BaseCommandBlock` and `CommandBlockEntity`
/// key with its vanilla default (`CommandBlockEntity.saveAdditional` over
/// `BaseCommandBlock.save`): the chain block starts automatic, the impulse and repeating
/// blocks do not; `LastOutput`, `CustomName` and `LastExecution` are absent.
#[test]
fn a_fresh_command_block_saves_its_vanilla_defaults() {
    use plank_nbt::Tag;

    let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
        .and_then(|r| r.id_of("minecraft:command_block"))
        .unwrap();
    for (block_name, auto) in [
        ("command_block", 0),
        ("repeating_command_block", 0),
        ("chain_command_block", 1),
    ] {
        let entity =
            super::block_entity::new_for_block(kind, s(block_name), BlockPos::new(1, 64, 2))
                .unwrap();
        let nbt = &entity.nbt;
        assert_eq!(nbt.string("Command"), Some(""), "{block_name}");
        assert_eq!(nbt.int("SuccessCount"), Some(0), "{block_name}");
        assert_eq!(nbt.byte("TrackOutput"), Some(1), "{block_name}");
        assert_eq!(nbt.byte("UpdateLastExecution"), Some(1), "{block_name}");
        assert_eq!(nbt.byte("powered"), Some(0), "{block_name}");
        assert_eq!(nbt.byte("conditionMet"), Some(0), "{block_name}");
        assert_eq!(nbt.byte("auto"), Some(auto), "{block_name}");
        for absent in ["CustomName", "LastOutput", "LastExecution"] {
            assert!(nbt.get(absent).is_none(), "{block_name}: {absent} saved");
        }
        assert_eq!(
            nbt.get("components"),
            Some(&Tag::Compound(plank_nbt::Compound::new())),
            "{block_name}"
        );
    }
}

/// A lightning rod placed on the tip of another faces the clicked face
/// (`LightningRodBlock.getStateForPlacement`); only the end rod flips to face back when
/// placed on a rod that faces the clicked face (`EndRodBlock.getStateForPlacement`).
#[test]
fn mv_b2_lightning_rod_on_a_rod_keeps_the_clicked_face() {
    let mut world = MemoryWorld::new();
    let base = p(0, 0, 0);
    let above = p(0, 1, 0);
    let who = placer(0.0, 90.0);
    world.put(base, sw("lightning_rod", &[("facing", "up")]));
    place(&mut world, &who, "lightning_rod", top(base));
    assert_eq!(get(world.state(above), "facing"), Some("up"));
    let base = p(0, 0, 2);
    let above = p(0, 1, 2);
    world.put(base, sw("end_rod", &[("facing", "up")]));
    place(&mut world, &who, "end_rod", top(base));
    assert_eq!(get(world.state(above), "facing"), Some("down"));
}

/// A two-high item clears the cell above to water when it holds any water
/// (`DoubleHighBlockItem.placeBlock`, `LevelReader.isWaterAt`), so a small dripleaf
/// placed under flowing water has a waterlogged upper half.
#[test]
fn mv_b2_two_high_placement_over_flowing_water() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(0, -1, 0), s("clay"));
    world.put(p(0, 1, 0), sw("water", &[("level", "1")]));
    let who = placer(0.0, 0.0);
    place(&mut world, &who, "small_dripleaf", top(p(0, -1, 0)));
    assert_eq!(
        super::state::name(world.state(p(0, 1, 0))),
        "minecraft:small_dripleaf",
        "the upper half"
    );
    assert!(get_bool(world.state(p(0, 1, 0)), "waterlogged"));
}

/// The clone stack of a banner keeps what its block entity collects, its patterns and its
/// custom name (`BannerBlockEntity.getItem`, with or without the data modifier); a chest's
/// stays the plain item.
#[test]
fn a_banner_clone_stack_keeps_its_block_entity_components() {
    use plank_items::components::deep::BannerLayer;
    use plank_items::components::scalar::DyeColor;
    use plank_items::components::text::Text;
    use plank_items::ops::NbtOps;
    use plank_items::registry::{BannerPatterns, Holder, Ref};
    use plank_items::{ComponentType, ComponentValue};
    use plank_nbt::Tag;
    plank_mojang::testing::install_registries().expect("official server jar");

    let kind_of = |name| {
        plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of(name))
            .unwrap()
    };
    let pattern =
        plank_items::registry::id_of("minecraft:banner_pattern", "minecraft:stripe_top").unwrap();
    let layer = BannerLayer {
        pattern: Holder::Reference(Ref::<BannerPatterns>::from_id(pattern).unwrap()),
        color: DyeColor::Red,
    };
    let patterns = ComponentValue::BannerPatterns(std::sync::Arc::new(vec![layer]));
    let name = ComponentValue::Text(std::sync::Arc::new(Text::literal("Striped")));
    let mut banner =
        super::block_entity::new_with_defaults(kind_of("minecraft:banner"), 0, 64, 0).unwrap();
    banner.nbt.insert(
        "patterns",
        patterns
            .encode(ComponentType::BANNER_PATTERNS, &NbtOps)
            .unwrap(),
    );
    banner.nbt.insert(
        "CustomName",
        name.encode(ComponentType::CUSTOM_NAME, &NbtOps).unwrap(),
    );
    let banner_item = ItemStack::of(ItemId::from_name("minecraft:white_banner").unwrap(), 1);
    let mut picked = banner_item.clone();
    super::block_entity::apply_implicit_components(&banner, &mut picked);
    assert_eq!(picked.get(ComponentType::BANNER_PATTERNS), Some(&patterns));
    assert_eq!(picked.get(ComponentType::CUSTOM_NAME), Some(&name));

    let mut chest =
        super::block_entity::new_with_defaults(kind_of("minecraft:chest"), 0, 64, 0).unwrap();
    chest
        .nbt
        .insert("CustomName", Tag::String("Kept".to_owned()));
    let chest_item = ItemStack::of(ItemId::from_name("minecraft:chest").unwrap(), 1);
    let mut picked = chest_item.clone();
    super::block_entity::apply_implicit_components(&chest, &mut picked);
    assert_eq!(picked, chest_item);
}

/// `WitherWallSkullBlock.setPlacedBy`: the last skull of a wither lying flat may be a wall
/// skull on the side of the soul sand; a skeleton's wall skull builds nothing.
#[test]
fn a_wall_wither_skull_completes_the_wither() {
    use crate::blocks::families::state::{with_dir, with_int};

    let wither = crate::entity::types::type_id("minecraft:wither").unwrap();
    let block = |name: &str| default_state(name).unwrap();
    for (last, built) in [
        ("minecraft:wither_skeleton_wall_skull", true),
        ("minecraft:skeleton_wall_skull", false),
    ] {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 2;
        // Stem at z 0, arms at z 1, skulls at z 2.
        let sand = [(0, 0), (-1, 1), (0, 1), (1, 1)];
        for (x, z) in sand {
            world.put(BlockPos::new(x, 64, z), block("minecraft:soul_sand"));
        }
        let skull = block("minecraft:wither_skeleton_skull");
        world.put(BlockPos::new(-1, 64, 2), with_int(skull, "rotation", 0));
        world.put(BlockPos::new(1, 64, 2), with_int(skull, "rotation", 0));
        let at = BlockPos::new(0, 64, 2);
        let state = with_dir(block(last), "facing", Direction::South);
        world.put(at, state);
        let behaviour = world.behaviour();
        behaviour.set_placed_by(&mut world, state, at, None, None);
        let withers = world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| entity.base.type_id == wither)
            .count();
        assert_eq!(withers, usize::from(built), "{last}");
        for (x, z) in sand {
            assert_eq!(world.state(BlockPos::new(x, 64, z)) == 0, built, "{last}");
        }
    }
}

/// A geyser whose ground changes from lava to magma turns dormant through the shape update
/// and draws its countdown afresh; its block event goes to the clients.
#[test]
fn a_potent_sulfur_shape_update_resets_the_countdown() {
    use crate::blocks::families::state::get;
    use plank_nbt::Tag;

    let pos = BlockPos::new(0, 64, 0);
    let below = BlockPos::new(0, 63, 0);
    let block = |name: &str| default_state(name).unwrap();
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 65, 0), block("minecraft:water"));
    world.set_block_default(pos, block("minecraft:potent_sulfur"), UpdateFlags::ALL);
    world.set_block_default(below, block("minecraft:lava"), UpdateFlags::ALL);
    assert_eq!(
        get(world.state(pos), "potent_sulfur_state"),
        Some("continuous")
    );
    let countdown = |world: &MemoryWorld| {
        world
            .block_entity(pos)
            .and_then(|entity| entity.nbt.get("countdown").cloned())
    };
    world
        .block_entity_quiet_mut(pos)
        .unwrap()
        .nbt
        .insert("countdown", Tag::Int(5));
    world.set_block_default(below, block("minecraft:magma_block"), UpdateFlags::ALL);
    let state = world.state(pos);
    assert_eq!(get(state, "potent_sulfur_state"), Some("dormant"));
    assert_eq!(countdown(&world), Some(Tag::Int(-1)));
    let behaviour = world.behaviour();
    assert!(behaviour.trigger_event(&mut world, state, pos, 0, 0));
}

/// The four sides of a stored `sherds` compound, as item ids.
fn sherd_ids(entity: &plank_world::BlockEntity) -> Option<Vec<String>> {
    let sherds = entity.nbt.compound("sherds")?;
    Some(
        ["back", "left", "right", "front"]
            .iter()
            .filter_map(|side| sherds.compound(side)?.string("id").map(str::to_owned))
            .collect(),
    )
}

/// An item's default components reach the placed block too: a plain decorated pot is made
/// of four bricks, though its stack carries no component of its own.
#[test]
fn a_plain_decorated_pot_stores_its_four_bricks() {
    use plank_data::{GameVersion, game_data};
    use plank_items::components::records::PotDecorations;
    use plank_items::{ComponentType, ComponentValue};
    plank_mojang::testing::install_registries().expect("official server jar");

    let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
        .and_then(|r| r.id_of("minecraft:decorated_pot"))
        .unwrap();
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let pot = ItemStack::of(ItemId::from_name("minecraft:decorated_pot").unwrap(), 1);
            let place = |stack: &ItemStack| {
                let mut entity = super::block_entity::new_with_defaults(kind, 0, 64, 0).unwrap();
                super::block_entity::apply_components(&mut entity, stack);
                entity
            };
            assert_eq!(
                sherd_ids(&place(&pot)),
                Some(vec!["minecraft:brick".to_owned(); 4]),
                "{version:?}"
            );
            // A pot without any decoration saves no `sherds`.
            let mut bare = pot.clone();
            bare.set(
                ComponentType::POT_DECORATIONS,
                ComponentValue::PotDecorations(std::sync::Arc::new(PotDecorations {
                    back: None,
                    left: None,
                    right: None,
                    front: None,
                })),
            );
            assert_eq!(sherd_ids(&place(&bare)), None, "{version:?}");
        });
    }
}

/// Of the components a block entity reads from the placed item, only one has a default
/// with content, on one item: every other default is the fresh block entity's own value, so
/// placing writes nothing for it.
#[test]
fn only_the_decorated_pot_has_a_default_component_with_content() {
    use plank_data::{GameVersion, game_data};
    use plank_items::ComponentType as T;
    use plank_items::ops::NbtOps;
    use plank_nbt::Tag;
    plank_mojang::testing::install_registries().expect("official server jar");

    let read_by_block_entities = [
        T::CUSTOM_NAME,
        T::LOCK,
        T::CONTAINER,
        T::CONTAINER_LOOT,
        T::BANNER_PATTERNS,
        T::PROFILE,
        T::NOTE_BLOCK_SOUND,
        T::SIGN_TEXT_FRONT,
        T::SIGN_TEXT_BACK,
        T::WAXED,
        T::BEES,
        T::POT_DECORATIONS,
    ];
    let items = plank_data::registry::static_registry("minecraft:item").unwrap();
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let blank_sign = super::block_entity::default_fields(
                plank_data::registry::static_registry("minecraft:block_entity_type")
                    .and_then(|r| r.id_of("minecraft:sign"))
                    .unwrap(),
            );
            let mut found = Vec::new();
            for id in 0..items.len() {
                let name = items.entry(u32::try_from(id).unwrap()).unwrap();
                let Some(item) = ItemId::from_name(name) else {
                    continue;
                };
                let stack = ItemStack::of(item, 1);
                if stack.is_empty() {
                    continue;
                }
                for ty in read_by_block_entities {
                    let Some(value) = stack.get(ty) else { continue };
                    let tag = value.encode(ty, &NbtOps).unwrap();
                    let empty = matches!(&tag, Tag::List(list) if list.is_empty())
                        || (matches!(ty, T::SIGN_TEXT_FRONT | T::SIGN_TEXT_BACK)
                            && blank_sign.compound("front_text").is_some_and(|blank| {
                                tag.as_compound()
                                    .is_some_and(|t| t.list("messages") == blank.list("messages"))
                            }));
                    if !empty {
                        found.push(format!("{name} {}", ty.name()));
                    }
                }
            }
            assert_eq!(
                found,
                ["minecraft:decorated_pot minecraft:pot_decorations"],
                "{version:?}"
            );
        });
    }
}
