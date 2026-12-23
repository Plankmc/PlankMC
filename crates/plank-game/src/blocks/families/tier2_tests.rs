//! Tier-2 family tests (W5) against hand-computed vanilla expectations: tool state swaps,
//! multiface sheets and vines, mushroom blocks, chorus, scaffolding, campfires, lecterns,
//! bells, tripwire, mangrove roots, farmland and paths.

use plank_data::blocks::{block, default_state};
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::state::{get, get_bool, name};
use super::{Family, family, tier2_lectern, tier2_tools};
use crate::blocks::sign::{SignEditors, sound_id};
use crate::interaction::place::{Placed, place_block_item};
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply, use_item_on,
};
use crate::loot::random::LegacyRandom;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use crate::world::ticks::{TickKind, has_scheduled_tick};
use crate::world::{BlockWorld, Direction};

/// The test player's entity id (excluded from its own sounds and level events).
const USER: i32 = 7;

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(properties)
        .unwrap()
}

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn player(mode: GameMode, yaw: f32, pitch: f32) -> Placer {
    Placer {
        entity_id: USER,
        uuid: 0xAB,
        mode,
        yaw,
        pitch,
        eyes: Vec3::new(0.5, 1.62, 3.5),
        feet: Vec3::new(0.5, 0.0, 3.5),
        secondary_use: false,
        op_level: 0,
    }
}

/// A creative player looking north and down.
fn north() -> Placer {
    player(GameMode::Creative, 180.0, 60.0)
}

/// A survival player looking north and down.
fn survivor() -> Placer {
    player(GameMode::Survival, 180.0, 60.0)
}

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

/// The centre of `face` of `pos`.
fn face(pos: BlockPos, face: Direction) -> Hit {
    let cursor = match face {
        Direction::Down => [0.5, 0.0, 0.5],
        Direction::Up => [0.5, 1.0, 0.5],
        Direction::North => [0.5, 0.5, 0.0],
        Direction::South => [0.5, 0.5, 1.0],
        Direction::West => [0.0, 0.5, 0.5],
        Direction::East => [1.0, 0.5, 0.5],
    };
    hit(pos, face, cursor)
}

fn top(pos: BlockPos) -> Hit {
    face(pos, Direction::Up)
}

fn item(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(&format!("minecraft:{name}")).unwrap(), 1)
}

fn place(world: &mut MemoryWorld, who: &Placer, name: &str, at: Hit) -> Placed {
    let mut stack = ItemStack::of(ItemId::from_name(&format!("minecraft:{name}")).unwrap(), 16);
    let mut signs = SignEditors::new();
    place_block_item(world, who, Hand::Main, &mut stack, at, &mut signs, true)
}

/// `use_item_on` with the main hand, no container hook.
fn use_main(
    world: &mut MemoryWorld,
    who: &Placer,
    stack: &mut ItemStack,
    off_hand: &ItemStack,
    at: Hit,
) -> UseOutcome {
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: who,
        signs: &mut signs,
        random: &mut random,
        containers: &mut hook,
        hotbar: None,
    };
    use_item_on(world, &mut context, Hand::Main, stack, off_hand, at)
}

fn floor(world: &mut MemoryWorld) {
    for x in -3..=8 {
        for z in -3..=3 {
            world.put(p(x, -1, z), s("stone"));
        }
    }
}

/// Drains the world events: `(sound id, except)` of the sounds and `(event, pos, except)` of
/// the level events.
#[allow(clippy::type_complexity)]
fn drain(world: &mut MemoryWorld) -> (Vec<(u32, Option<i32>)>, Vec<(i32, BlockPos, Option<i32>)>) {
    let mut sounds = Vec::new();
    let mut events = Vec::new();
    for event in world.context().events.drain() {
        match event {
            WorldEvent::Sound { sound, except, .. } => sounds.push((sound, except)),
            WorldEvent::LevelEvent {
                event, pos, except, ..
            } => events.push((event, pos, except)),
            _ => {}
        }
    }
    (sounds, events)
}

fn sound(name: &str) -> u32 {
    sound_id(name).unwrap()
}

const SUCCESS: InteractionResult = InteractionResult::Success(SwingSource::Client);

// ---------------------------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------------------------

#[test]
fn transformer_data_is_understood() {
    assert!(
        tier2_tools::all_transforms_known().is_empty(),
        "{:?}",
        tier2_tools::all_transforms_known()
    );
    // Stripping; scraping and waxing off, each for plain blocks, copper chests and doors.
    assert_eq!(tier2_tools::transform_count("minecraft:axe"), 7);
    assert_eq!(tier2_tools::transform_count("minecraft:hoe"), 2);
    assert_eq!(tier2_tools::transform_count("minecraft:shovel"), 1);
    assert_eq!(
        tier2_tools::transformer_of(&item("iron_axe")),
        Some("minecraft:axe")
    );
    assert_eq!(
        tier2_tools::transformer_of(&item("wooden_hoe")),
        Some("minecraft:hoe")
    );
    assert_eq!(tier2_tools::transformer_of(&item("stick")), None);
}

#[test]
fn axe_strips_a_log_keeping_its_axis_and_wears() {
    let mut world = MemoryWorld::new();
    world.put(p(0, 0, 0), sw("oak_log", &[("axis", "x")]));
    let mut axe = item("iron_axe");
    let out = use_main(
        &mut world,
        &survivor(),
        &mut axe,
        &ItemStack::EMPTY,
        top(p(0, 0, 0)),
    );
    assert_eq!(out.result, SUCCESS);
    assert!(out.replies.is_empty());
    let state = world.state(p(0, 0, 0));
    assert_eq!(name(state), "minecraft:stripped_oak_log");
    assert_eq!(get(state, "axis"), Some("x"));
    assert_eq!(axe.damage(), 1);
    let (sounds, events) = drain(&mut world);
    assert_eq!(sounds, [(sound("minecraft:item.axe.strip"), Some(USER))]);
    assert!(events.is_empty(), "stripping has no particle: {events:?}");
    // Stripped wood has nothing left to strip: the axe passes.
    let out = use_main(
        &mut world,
        &survivor(),
        &mut axe,
        &ItemStack::EMPTY,
        top(p(0, 0, 0)),
    );
    assert_eq!(out.result, InteractionResult::Pass);
    assert_eq!(axe.damage(), 1);
}

#[test]
fn axe_scrapes_and_unwaxes_copper_with_its_particles() {
    let mut world = MemoryWorld::new();
    world.put(p(0, 0, 0), s("exposed_copper"));
    let mut axe = item("iron_axe");
    use_main(
        &mut world,
        &north(),
        &mut axe,
        &ItemStack::EMPTY,
        top(p(0, 0, 0)),
    );
    assert_eq!(world.state(p(0, 0, 0)), s("copper_block"));
    let (sounds, events) = drain(&mut world);
    assert_eq!(sounds, [(sound("minecraft:item.axe.scrape"), Some(USER))]);
    assert_eq!(events, [(3005, p(0, 0, 0), Some(USER))]);
    assert_eq!(axe.damage(), 0, "creative tools take no damage");

    let waxed = sw("waxed_cut_copper_stairs", &[("facing", "east")]);
    world.put(p(3, 0, 0), waxed);
    use_main(
        &mut world,
        &north(),
        &mut axe,
        &ItemStack::EMPTY,
        top(p(3, 0, 0)),
    );
    let state = world.state(p(3, 0, 0));
    assert_eq!(name(state), "minecraft:cut_copper_stairs");
    assert_eq!(get(state, "facing"), Some("east"));
    let (sounds, events) = drain(&mut world);
    assert_eq!(sounds, [(sound("minecraft:item.axe.wax_off"), Some(USER))]);
    assert_eq!(events, [(3004, p(3, 0, 0), Some(USER))]);
}

#[test]
fn axe_scrapes_both_halves_of_copper_doors_and_double_chests() {
    let mut world = MemoryWorld::new();
    let lower = sw(
        "exposed_copper_door",
        &[("half", "lower"), ("facing", "north"), ("hinge", "right")],
    );
    let upper = sw(
        "exposed_copper_door",
        &[("half", "upper"), ("facing", "north"), ("hinge", "right")],
    );
    world.put(p(0, -1, 0), s("stone"));
    world.put(p(0, 0, 0), lower);
    world.put(p(0, 1, 0), upper);
    // Doors and chests open on use: the player sneaks so that the axe is used instead.
    let sneaking = Placer {
        secondary_use: true,
        ..north()
    };
    let mut axe = item("iron_axe");
    use_main(
        &mut world,
        &sneaking,
        &mut axe,
        &ItemStack::EMPTY,
        face(p(0, 0, 0), Direction::South),
    );
    for (pos, half) in [(p(0, 0, 0), "lower"), (p(0, 1, 0), "upper")] {
        let state = world.state(pos);
        assert_eq!(name(state), "minecraft:copper_door", "{half}");
        assert_eq!(get(state, "half"), Some(half));
        assert_eq!(get(state, "hinge"), Some("right"));
    }
    drain(&mut world);

    // A double chest facing north: the left half at x=3 connects east to the right half.
    let left = sw(
        "weathered_copper_chest",
        &[("type", "left"), ("facing", "north")],
    );
    let right = sw(
        "weathered_copper_chest",
        &[("type", "right"), ("facing", "north")],
    );
    world.put(p(3, 0, 0), left);
    world.put(p(4, 0, 0), right);
    use_main(
        &mut world,
        &sneaking,
        &mut axe,
        &ItemStack::EMPTY,
        face(p(3, 0, 0), Direction::South),
    );
    for (pos, kind) in [(p(3, 0, 0), "left"), (p(4, 0, 0), "right")] {
        let state = world.state(pos);
        assert_eq!(name(state), "minecraft:exposed_copper_chest", "{kind}");
        assert_eq!(get(state, "type"), Some(kind));
    }
    let (_, events) = drain(&mut world);
    assert_eq!(
        events,
        [
            (3005, p(3, 0, 0), Some(USER)),
            (3005, p(4, 0, 0), Some(USER))
        ]
    );
}

/// Copper chests pair when placed whatever their weathering (`CopperChestBlock`):
/// any copper chest counts as a partner, and both halves take the least-oxidized
/// stage of the pair (unwaxed first when only one half is waxed). A plain chest
/// never pairs with a copper one.
#[test]
fn copper_chests_pair_across_weathering_when_placed() {
    // (existing single chest facing south, placed item, expected blocks after)
    let cases: &[(&str, &str, &str, &str)] = &[
        // existing, placed, new half, existing half (both paired, facing south)
        (
            "weathered_copper_chest",
            "copper_chest",
            "copper_chest",
            "copper_chest",
        ),
        (
            "copper_chest",
            "weathered_copper_chest",
            "copper_chest",
            "copper_chest",
        ),
        (
            "oxidized_copper_chest",
            "exposed_copper_chest",
            "exposed_copper_chest",
            "exposed_copper_chest",
        ),
        (
            "waxed_weathered_copper_chest",
            "exposed_copper_chest",
            "exposed_copper_chest",
            "exposed_copper_chest",
        ),
        (
            "waxed_copper_chest",
            "oxidized_copper_chest",
            "copper_chest",
            "copper_chest",
        ),
        (
            "weathered_copper_chest",
            "weathered_copper_chest",
            "weathered_copper_chest",
            "weathered_copper_chest",
        ),
    ];
    for (existing, placed, new_block, existing_block) in cases {
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        world.put(p(1, -1, 0), s("stone"));
        world.put(
            p(0, 0, 0),
            sw(existing, &[("type", "single"), ("facing", "south")]),
        );
        let placed_result = place(&mut world, &north(), placed, top(p(1, -1, 0)));
        assert!(
            placed_result.result.consumes_action(),
            "{existing} + {placed}: {placed_result:?}"
        );
        let new_state = world.state(p(1, 0, 0));
        let old_state = world.state(p(0, 0, 0));
        assert_eq!(
            name(new_state),
            &format!("minecraft:{new_block}"),
            "{existing} + {placed}: the placed half"
        );
        assert_eq!(
            get(new_state, "type"),
            Some("left"),
            "{existing} + {placed}"
        );
        assert_eq!(get(new_state, "facing"), Some("south"));
        assert_eq!(
            name(old_state),
            &format!("minecraft:{existing_block}"),
            "{existing} + {placed}: the existing half"
        );
        assert_eq!(get(old_state, "type"), Some("right"));
        assert_eq!(get(old_state, "facing"), Some("south"));
    }

    // A plain chest is no partner for a copper chest.
    let mut world = MemoryWorld::new();
    world.put(p(0, -1, 0), s("stone"));
    world.put(p(1, -1, 0), s("stone"));
    world.put(
        p(0, 0, 0),
        sw("chest", &[("type", "single"), ("facing", "south")]),
    );
    let placed_result = place(&mut world, &north(), "copper_chest", top(p(1, -1, 0)));
    assert!(placed_result.result.consumes_action());
    let new_state = world.state(p(1, 0, 0));
    assert_eq!(name(new_state), "minecraft:copper_chest");
    assert_eq!(get(new_state, "type"), Some("single"));
    assert_eq!(name(world.state(p(0, 0, 0))), "minecraft:chest");
    assert_eq!(get(world.state(p(0, 0, 0)), "type"), Some("single"));
}

#[test]
fn hoe_tills_under_air_only_and_never_from_below() {
    let mut world = MemoryWorld::new();
    let mut hoe = item("iron_hoe");
    world.put(p(0, 0, 0), s("grass_block"));
    let out = use_main(
        &mut world,
        &survivor(),
        &mut hoe,
        &ItemStack::EMPTY,
        top(p(0, 0, 0)),
    );
    assert_eq!(out.result, SUCCESS);
    let farmland = world.state(p(0, 0, 0));
    assert_eq!(name(farmland), "minecraft:farmland");
    assert_eq!(get(farmland, "moisture"), Some("0"));
    assert_eq!(hoe.damage(), 1);
    let (sounds, _) = drain(&mut world);
    assert_eq!(sounds, [(sound("minecraft:item.hoe.till"), Some(USER))]);

    // A block above, or a click on the bottom face: nothing.
    world.put(p(2, 0, 0), s("dirt"));
    world.put(p(2, 1, 0), s("stone"));
    let out = use_main(
        &mut world,
        &survivor(),
        &mut hoe,
        &ItemStack::EMPTY,
        top(p(2, 0, 0)),
    );
    assert_eq!(out.result, InteractionResult::Pass);
    world.put(p(4, 0, 0), s("dirt"));
    let below = face(p(4, 0, 0), Direction::Down);
    let out = use_main(&mut world, &survivor(), &mut hoe, &ItemStack::EMPTY, below);
    assert_eq!(out.result, InteractionResult::Pass);
    assert_eq!(world.state(p(4, 0, 0)), s("dirt"));
    assert_eq!(hoe.damage(), 1);

    // Coarse dirt becomes dirt.
    world.put(p(6, 0, 0), s("coarse_dirt"));
    use_main(
        &mut world,
        &survivor(),
        &mut hoe,
        &ItemStack::EMPTY,
        top(p(6, 0, 0)),
    );
    assert_eq!(world.state(p(6, 0, 0)), s("dirt"));

    // Rooted dirt becomes dirt from any face, dropping hanging roots out of the clicked face.
    drain(&mut world);
    world.put(p(8, 0, 0), s("rooted_dirt"));
    world.put(p(8, 1, 0), s("stone"));
    use_main(
        &mut world,
        &survivor(),
        &mut hoe,
        &ItemStack::EMPTY,
        face(p(8, 0, 0), Direction::East),
    );
    assert_eq!(world.state(p(8, 0, 0)), s("dirt"));
    let drops: Vec<(ItemStack, [f64; 3])> = world
        .context()
        .events
        .events()
        .iter()
        .filter_map(|e| match e {
            WorldEvent::SpawnItem { stack, pos, .. } => Some((stack.clone(), *pos)),
            _ => None,
        })
        .collect();
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].0, item("hanging_roots"));
    // Just outside the east face.
    assert!((drops[0].1[0] - (8.0 + 0.5 + 0.625)).abs() < 1e-9);
}

#[test]
fn shovel_flattens_dirt_and_douses_lit_campfires() {
    let mut world = MemoryWorld::new();
    let mut shovel = item("iron_shovel");
    world.put(p(0, 0, 0), s("dirt"));
    use_main(
        &mut world,
        &survivor(),
        &mut shovel,
        &ItemStack::EMPTY,
        top(p(0, 0, 0)),
    );
    assert_eq!(world.state(p(0, 0, 0)), s("dirt_path"));
    let (sounds, _) = drain(&mut world);
    assert_eq!(
        sounds,
        [(sound("minecraft:item.shovel.flatten"), Some(USER))]
    );

    // A lit campfire: the campfire's own use puts it out, for everyone to hear.
    world.put(p(2, 0, 0), s("campfire"));
    world.listen(p(2, 0, 0), 16);
    assert!(get_bool(world.state(p(2, 0, 0)), "lit"));
    let out = use_main(
        &mut world,
        &survivor(),
        &mut shovel,
        &ItemStack::EMPTY,
        top(p(2, 0, 0)),
    );
    assert_eq!(out.result, SUCCESS);
    assert!(!get_bool(world.state(p(2, 0, 0)), "lit"));
    let (_, events) = drain(&mut world);
    assert_eq!(events, [(1009, p(2, 0, 0), None)]);
    // The douse posts `block_change` with the player as source.
    let posts: Vec<crate::world::memory::GameEventPost> = world
        .take_game_events()
        .into_iter()
        .filter(|post| post.origin == Vec3::new(2.5, 0.5, 0.5))
        .collect();
    assert_eq!(
        posts,
        [crate::world::memory::GameEventPost {
            event: crate::world::game_event::GameEvent::BLOCK_CHANGE,
            origin: Vec3::new(2.5, 0.5, 0.5),
            context: crate::world::game_event::GameEventContext::of(
                crate::entity::EntityRef::Player(USER)
            ),
        }]
    );
    assert_eq!(shovel.damage(), 2);
    // Out already: nothing to douse, and campfires do not flatten.
    let out = use_main(
        &mut world,
        &survivor(),
        &mut shovel,
        &ItemStack::EMPTY,
        top(p(2, 0, 0)),
    );
    assert_eq!(out.result, InteractionResult::Pass);
    assert_eq!(shovel.damage(), 2);
}

#[test]
fn a_shield_in_the_off_hand_keeps_the_tool_from_transforming() {
    let mut world = MemoryWorld::new();
    world.put(p(0, 0, 0), s("oak_log"));
    let mut axe = item("iron_axe");
    let shield = item("shield");
    let out = use_main(&mut world, &survivor(), &mut axe, &shield, top(p(0, 0, 0)));
    assert_eq!(out.result, InteractionResult::Pass);
    assert_eq!(world.state(p(0, 0, 0)), s("oak_log"));
    // Sneaking: block use is skipped (something in hand) and the axe strips.
    let sneaking = Placer {
        secondary_use: true,
        ..survivor()
    };
    use_main(&mut world, &sneaking, &mut axe, &shield, top(p(0, 0, 0)));
    assert_eq!(name(world.state(p(0, 0, 0))), "minecraft:stripped_oak_log");
}

#[test]
fn a_tool_that_breaks_reports_its_hand() {
    let mut world = MemoryWorld::new();
    world.put(p(0, 0, 0), s("oak_log"));
    let mut axe = item("wooden_axe");
    let max = axe.max_damage().unwrap();
    axe.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
    let out = use_main(
        &mut world,
        &survivor(),
        &mut axe,
        &ItemStack::EMPTY,
        top(p(0, 0, 0)),
    );
    assert_eq!(out.result, SUCCESS);
    assert_eq!(out.replies, [UseReply::ItemBroke { hand: Hand::Main }]);
    assert!(axe.is_empty());
    assert_eq!(name(world.state(p(0, 0, 0))), "minecraft:stripped_oak_log");
}

// ---------------------------------------------------------------------------------------------
// Block families
// ---------------------------------------------------------------------------------------------

#[test]
fn glow_lichen_takes_supported_faces_and_loses_them_with_their_support() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = north();
    place(&mut world, &who, "glow_lichen", top(p(0, -1, 0)));
    let lichen = world.state(p(0, 0, 0));
    assert_eq!(family(lichen), Family::Multiface);
    assert!(get_bool(lichen, "down"));
    assert!(!get_bool(lichen, "north"));
    // A wall to the north: clicking the lichen with lichen adds the north face in place.
    world.put(p(0, 0, -1), s("stone"));
    let placed = place(&mut world, &who, "glow_lichen", top(p(0, 0, 0)));
    assert!(placed.result.consumes_action());
    let lichen = world.state(p(0, 0, 0));
    assert!(get_bool(lichen, "down") && get_bool(lichen, "north"));
    assert_eq!(world.state(p(0, 1, 0)), 0);
    // The wall goes: so does the north face; the floor goes: so does the block.
    world.set_block_default(p(0, 0, -1), 0, UpdateFlags::ALL);
    let lichen = world.state(p(0, 0, 0));
    assert!(get_bool(lichen, "down") && !get_bool(lichen, "north"));
    world.set_block_default(p(0, -1, 0), 0, UpdateFlags::ALL);
    assert_eq!(world.state(p(0, 0, 0)), 0);
    // Any other block replaces a sheet.
    place(&mut world, &who, "glow_lichen", top(p(2, -1, 0)));
    place(&mut world, &who, "stone", top(p(2, 0, 0)));
    assert_eq!(world.state(p(2, 0, 0)), s("stone"));
    // A sheet needs a full face to stand on.
    world.put(p(4, -1, 0), sw("stone_slab", &[("type", "bottom")]));
    world.put(p(4, 0, 0), 0);
    let refused = place(
        &mut world,
        &who,
        "sculk_vein",
        hit(p(4, -1, 0), Direction::Up, [0.5, 0.5, 0.5]),
    );
    assert_eq!(refused.result, InteractionResult::Fail);
}

#[test]
fn vines_hang_on_walls_and_under_vines() {
    let mut world = MemoryWorld::new();
    world.put(p(0, 1, -1), s("stone"));
    // Clicking the wall's south face: the vine takes its north face.
    place(
        &mut world,
        &north(),
        "vine",
        face(p(0, 1, -1), Direction::South),
    );
    let upper = world.state(p(0, 1, 0));
    assert_eq!(family(upper), Family::Vine);
    assert!(get_bool(upper, "north"));
    // A vine below with the same face survives without a wall of its own...
    let lower = upper;
    world.put(p(0, 0, 0), lower);
    assert!(super::can_survive(&world, lower, p(0, 0, 0)));
    // ... until the vine above goes.
    world.set_block_default(p(0, 1, 0), 0, UpdateFlags::ALL);
    assert_eq!(world.state(p(0, 0, 0)), 0);
    // No wall anywhere: a vine cannot be placed.
    let refused = place(
        &mut world,
        &north(),
        "vine",
        face(p(5, 0, 0), Direction::Up),
    );
    assert_eq!(refused.result, InteractionResult::Fail);
}

#[test]
fn mushroom_blocks_hide_the_faces_they_touch() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = north();
    place(&mut world, &who, "red_mushroom_block", top(p(0, -1, 0)));
    let first = world.state(p(0, 0, 0));
    for side in ["up", "down", "north", "south", "east", "west"] {
        assert!(get_bool(first, side), "{side}");
    }
    place(&mut world, &who, "red_mushroom_block", top(p(1, -1, 0)));
    let second = world.state(p(1, 0, 0));
    assert!(!get_bool(second, "west"));
    assert!(get_bool(second, "east"));
    assert!(
        !get_bool(world.state(p(0, 0, 0)), "east"),
        "the first follows"
    );
    // Another kind of mushroom block keeps its face.
    place(&mut world, &who, "brown_mushroom_block", top(p(2, -1, 0)));
    assert!(get_bool(world.state(p(2, 0, 0)), "west"));
    assert!(get_bool(world.state(p(1, 0, 0)), "east"));
}

#[test]
fn chorus_plants_connect_and_need_their_support() {
    let mut world = MemoryWorld::new();
    world.put(p(0, -1, 0), s("end_stone"));
    let who = north();
    place(&mut world, &who, "chorus_plant", top(p(0, -1, 0)));
    let plant = world.state(p(0, 0, 0));
    assert_eq!(family(plant), Family::ChorusPlant);
    assert!(get_bool(plant, "down"));
    assert!(!get_bool(plant, "up"));
    // A flower on top connects the plant upwards.
    place(&mut world, &who, "chorus_flower", top(p(0, 0, 0)));
    assert_eq!(name(world.state(p(0, 1, 0))), "minecraft:chorus_flower");
    assert!(get_bool(world.state(p(0, 0, 0)), "up"));
    // Neither stands on stone.
    world.put(p(3, -1, 0), s("stone"));
    assert_eq!(
        place(&mut world, &who, "chorus_plant", top(p(3, -1, 0))).result,
        InteractionResult::Fail
    );
    assert_eq!(
        place(&mut world, &who, "chorus_flower", top(p(3, -1, 0))).result,
        InteractionResult::Fail
    );
    // A flower in the air beside exactly one plant survives.
    let flower = s("chorus_flower");
    assert!(super::can_survive(&world, flower, p(1, 0, 0)));
    // Not with anything else beside it.
    world.put(p(2, 0, 0), s("stone"));
    assert!(!super::can_survive(&world, flower, p(1, 0, 0)));
}

#[test]
fn scaffolding_counts_its_distance_from_support() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = north();
    place(&mut world, &who, "scaffolding", top(p(0, -1, 0)));
    let grounded = world.state(p(0, 0, 0));
    assert_eq!(get(grounded, "distance"), Some("0"));
    assert!(!get_bool(grounded, "bottom"));
    assert!(has_scheduled_tick(
        &world,
        TickKind::Block,
        p(0, 0, 0),
        crate::world::block_id(s("scaffolding"))
    ));
    // Off the side of a supported scaffolding in the air: the item builds at the end of
    // the column (above the clicked scaffolding), not beside the clicked face.
    world.put(
        p(0, 5, 0),
        sw("scaffolding", &[("distance", "0"), ("bottom", "false")]),
    );
    place(
        &mut world,
        &who,
        "scaffolding",
        face(p(0, 5, 0), Direction::East),
    );
    let above = world.state(p(0, 6, 0));
    assert_eq!(name(above), "minecraft:scaffolding");
    assert_eq!(get(above, "distance"), Some("0"));
    assert!(!get_bool(above, "bottom"));
    assert_eq!(world.state(p(1, 5, 0)), 0);
    // A distance-6 piece clicked on the side still builds above it (distance 6 < 7).
    world.put(
        p(0, 9, 0),
        sw("scaffolding", &[("distance", "6"), ("bottom", "true")]),
    );
    place(
        &mut world,
        &who,
        "scaffolding",
        face(p(0, 9, 0), Direction::East),
    );
    let high = world.state(p(0, 10, 0));
    assert_eq!(name(high), "minecraft:scaffolding");
    assert_eq!(get(high, "distance"), Some("6"));
}

/// `ScaffoldingBlockItem.updatePlacementContext`: clicking a scaffolding with the item
/// builds at the end of its column — up from a side face, along the player's horizontal
/// direction from the top face (walking over further scaffolding to the first free
/// cell), and along the clicked face while sneaking; a blocked end fails without using
/// the item.
#[test]
fn scaffolding_item_builds_at_the_end_of_the_column() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    // A column of two on the stone.
    world.put(
        p(0, 0, 0),
        sw("scaffolding", &[("distance", "0"), ("bottom", "false")]),
    );
    world.put(
        p(0, 1, 0),
        sw("scaffolding", &[("distance", "0"), ("bottom", "false")]),
    );
    // Side face, not sneaking: above the column.
    place(
        &mut world,
        &north(),
        "scaffolding",
        face(p(0, 0, 0), Direction::East),
    );
    assert_eq!(name(world.state(p(0, 2, 0))), "minecraft:scaffolding");
    assert_eq!(world.state(p(1, 0, 0)), 0);
    // Top face: along the faced horizontal direction (east here).
    let mut east = north();
    east.yaw = -90.0;
    east.eyes = Vec3::new(3.5, 1.62, 0.5);
    east.feet = Vec3::new(3.5, 0.0, 0.5);
    place(&mut world, &east, "scaffolding", top(p(0, 2, 0)));
    assert_eq!(name(world.state(p(1, 2, 0))), "minecraft:scaffolding");
    assert_eq!(world.state(p(0, 3, 0)), 0);
    // Top face again: the walk passes the scaffolding just placed and lands beyond it.
    place(&mut world, &east, "scaffolding", top(p(0, 2, 0)));
    assert_eq!(name(world.state(p(2, 2, 0))), "minecraft:scaffolding");
    // Sneaking on a side face: along that face (north), not up.
    let mut sneaking = north();
    sneaking.secondary_use = true;
    place(
        &mut world,
        &sneaking,
        "scaffolding",
        face(p(0, 1, 0), Direction::North),
    );
    assert_eq!(name(world.state(p(0, 1, -1))), "minecraft:scaffolding");
    // The end of the column blocked by stone: the placement fails, the stack is kept.
    world.put(p(0, 3, 0), s("stone"));
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:scaffolding").unwrap(), 4);
    let mut signs = SignEditors::new();
    let placed = place_block_item(
        &mut world,
        &north(),
        Hand::Main,
        &mut stack,
        face(p(0, 2, 0), Direction::East),
        &mut signs,
        true,
    );
    assert_eq!(placed.result, InteractionResult::Fail);
    assert_eq!(stack.count(), 4);
}

#[test]
fn campfires_face_the_player_signal_over_hay_and_go_out_in_water() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(0, -1, 0), s("hay_block"));
    place(&mut world, &north(), "campfire", top(p(0, -1, 0)));
    let fire = world.state(p(0, 0, 0));
    assert_eq!(family(fire), Family::Campfire);
    assert_eq!(get(fire, "facing"), Some("north"));
    assert!(get_bool(fire, "lit"));
    assert!(get_bool(fire, "signal_fire"));
    assert!(!get_bool(fire, "waterlogged"));
    // The hay goes: no more signal.
    world.set_block_default(p(0, -1, 0), s("stone"), UpdateFlags::ALL);
    assert!(!get_bool(world.state(p(0, 0, 0)), "signal_fire"));
    // In a water source: waterlogged and unlit.
    world.put(p(2, 0, 0), s("water"));
    place(&mut world, &north(), "soul_campfire", top(p(2, -1, 0)));
    let wet = world.state(p(2, 0, 0));
    assert!(get_bool(wet, "waterlogged"));
    assert!(!get_bool(wet, "lit"));
}

#[test]
fn lecterns_face_the_player_and_decide_their_use_like_vanilla() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    place(&mut world, &north(), "lectern", top(p(0, -1, 0)));
    let lectern = world.state(p(0, 0, 0));
    assert_eq!(family(lectern), Family::Lectern);
    assert_eq!(get(lectern, "facing"), Some("south"));
    assert!(!get_bool(lectern, "has_book"));
    let use_with = |state, hand, stack: &ItemStack| tier2_lectern::use_item_on(state, hand, stack);
    let stone = item("stone");
    let book = item("written_book");
    assert_eq!(
        use_with(lectern, Hand::Main, &stone),
        InteractionResult::TryWithEmptyHand
    );
    assert_eq!(
        use_with(lectern, Hand::Main, &ItemStack::EMPTY),
        InteractionResult::Pass
    );
    assert_eq!(
        use_with(lectern, Hand::Off, &ItemStack::EMPTY),
        InteractionResult::TryWithEmptyHand
    );
    assert_eq!(use_with(lectern, Hand::Main, &book), SUCCESS);
    let with_book = super::state::with_bool(lectern, "has_book", true);
    assert_eq!(
        use_with(with_book, Hand::Main, &book),
        InteractionResult::TryWithEmptyHand
    );
    // Through the dispatch, a book goes on the lectern (M9b D35).
    let mut book = item("writable_book");
    let out = use_main(
        &mut world,
        &north(),
        &mut book,
        &ItemStack::EMPTY,
        top(p(0, 0, 0)),
    );
    assert_eq!(out.result, SUCCESS);
    assert!(super::state::get_bool(world.state(p(0, 0, 0)), "has_book"));
}

#[test]
fn bells_hang_stand_and_attach_to_one_or_two_walls() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = north();
    place(&mut world, &who, "bell", top(p(0, -1, 0)));
    let floor_bell = world.state(p(0, 0, 0));
    assert_eq!(get(floor_bell, "attachment"), Some("floor"));
    assert_eq!(get(floor_bell, "facing"), Some("north"));
    // Under a block: from the ceiling.
    world.put(p(2, 3, 0), s("stone"));
    place(&mut world, &who, "bell", face(p(2, 3, 0), Direction::Down));
    assert_eq!(get(world.state(p(2, 2, 0)), "attachment"), Some("ceiling"));
    // Between two walls: both; the far wall goes, the bell keeps the near one.
    world.put(p(4, 1, 0), s("stone"));
    world.put(p(6, 1, 0), s("stone"));
    place(&mut world, &who, "bell", face(p(4, 1, 0), Direction::East));
    let wall_bell = world.state(p(5, 1, 0));
    assert_eq!(get(wall_bell, "attachment"), Some("double_wall"));
    assert_eq!(get(wall_bell, "facing"), Some("west"));
    world.set_block_default(p(6, 1, 0), 0, UpdateFlags::ALL);
    let single = world.state(p(5, 1, 0));
    assert_eq!(get(single, "attachment"), Some("single_wall"));
    assert_eq!(get(single, "facing"), Some("west"));
    // Its wall goes too: the bell drops.
    world.set_block_default(p(4, 1, 0), 0, UpdateFlags::ALL);
    assert_eq!(world.state(p(5, 1, 0)), 0);
}

#[test]
fn tripwire_connects_to_wires_and_to_hooks_facing_it() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = north();
    // A hook on a wall to the west, facing east.
    world.put(p(-2, 0, 0), s("stone"));
    place(
        &mut world,
        &who,
        "tripwire_hook",
        face(p(-2, 0, 0), Direction::East),
    );
    let hook = world.state(p(-1, 0, 0));
    assert_eq!(get(hook, "facing"), Some("east"));
    assert!(!get_bool(hook, "attached"));
    place(&mut world, &who, "string", top(p(0, -1, 0)));
    let wire = world.state(p(0, 0, 0));
    assert_eq!(family(wire), Family::TripWire);
    assert!(get_bool(wire, "west"));
    assert!(!get_bool(wire, "east"));
    place(&mut world, &who, "string", top(p(1, -1, 0)));
    assert!(get_bool(world.state(p(1, 0, 0)), "west"));
    assert!(
        get_bool(world.state(p(0, 0, 0)), "east"),
        "the first wire follows"
    );
    // The hook's wall goes: the hook pops off and the wire lets go.
    world.set_block_default(p(-2, 0, 0), 0, UpdateFlags::ALL);
    assert_eq!(world.state(p(-1, 0, 0)), 0);
    assert!(!get_bool(world.state(p(0, 0, 0)), "west"));
}

#[test]
fn mangrove_roots_are_waterlogged_in_water() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(0, 0, 0), s("water"));
    place(&mut world, &north(), "mangrove_roots", top(p(0, -1, 0)));
    let roots = world.state(p(0, 0, 0));
    assert_eq!(family(roots), Family::Waterlogged);
    assert!(get_bool(roots, "waterlogged"));
    place(&mut world, &north(), "mangrove_roots", top(p(2, -1, 0)));
    assert!(!get_bool(world.state(p(2, 0, 0)), "waterlogged"));
}

#[test]
fn farmland_and_paths_are_dirt_under_solid_blocks() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = north();
    world.put(p(0, 1, 0), s("stone"));
    place(&mut world, &who, "farmland", top(p(0, -1, 0)));
    assert_eq!(world.state(p(0, 0, 0)), s("dirt"));
    place(&mut world, &who, "dirt_path", top(p(2, -1, 0)));
    assert_eq!(world.state(p(2, 0, 0)), s("dirt_path"));
    // A solid block put on the path schedules its return to dirt (D9: recorded).
    world.set_block_default(p(2, 1, 0), s("stone"), UpdateFlags::ALL);
    assert!(has_scheduled_tick(
        &world,
        TickKind::Block,
        p(2, 0, 0),
        crate::world::block_id(s("dirt_path"))
    ));
    // A fence gate may stand on a path.
    world.put(p(4, 1, 0), s("oak_fence_gate"));
    place(&mut world, &who, "dirt_path", top(p(4, -1, 0)));
    assert_eq!(world.state(p(4, 0, 0)), s("dirt_path"));
}

/// `DirtPathBlock.tick` (through the family) posts `BLOCK_CHANGE` with the dirt state.
#[test]
fn path_to_dirt_posts_the_block_change_vibration() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.put(p(0, 0, 0), s("dirt_path"));
    world.put(p(0, 1, 0), s("stone"));
    world.listen(p(0, 0, 0), 16);
    let path = world.state(p(0, 0, 0));
    crate::blocks::families::ticked::tilled(&mut world, path, p(0, 0, 0));
    assert_eq!(world.state(p(0, 0, 0)), s("dirt"));
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(
        posts[0].event,
        crate::world::game_event::GameEvent::BLOCK_CHANGE
    );
    assert_eq!(posts[0].context.affected_state, Some(s("dirt")));
}

#[test]
fn sugar_cane_needs_water_beside_its_soil_and_cactus_open_sides() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = north();
    for x in 0..=2 {
        world.put(p(x, -1, 0), s("sand"));
    }
    // Dry sand: refused. Water beside the sand: placed; on top of cane: placed.
    assert_eq!(
        place(&mut world, &who, "sugar_cane", top(p(0, -1, 0))).result,
        InteractionResult::Fail
    );
    world.put(p(0, -1, 1), s("water"));
    place(&mut world, &who, "sugar_cane", top(p(0, -1, 0)));
    assert_eq!(family(world.state(p(0, 0, 0))), Family::SugarCane);
    place(&mut world, &who, "sugar_cane", top(p(0, 0, 0)));
    assert_eq!(family(world.state(p(0, 1, 0))), Family::SugarCane);
    // The water goes; the next shape update of the cane schedules its breaking tick (D9:
    // recorded).
    world.set_block_default(p(0, -1, 1), s("stone"), UpdateFlags::ALL);
    world.set_block_default(p(-1, 0, 0), s("stone"), UpdateFlags::ALL);
    assert!(has_scheduled_tick(
        &world,
        TickKind::Block,
        p(0, 0, 0),
        crate::world::block_id(s("sugar_cane"))
    ));

    // Cactus: on sand with free sides; not beside a solid block.
    place(&mut world, &who, "cactus", top(p(2, -1, 0)));
    assert_eq!(family(world.state(p(2, 0, 0))), Family::Cactus);
    world.put(p(1, 0, 0), s("stone"));
    world.put(p(1, -1, 0), s("sand"));
    world.put(p(4, -1, 0), s("sand"));
    world.put(p(4, 0, 1), s("stone"));
    assert_eq!(
        place(&mut world, &who, "cactus", top(p(4, -1, 0))).result,
        InteractionResult::Fail
    );
    // A cactus flower sits on the cactus (`#support_override_cactus_flower`).
    place(&mut world, &who, "cactus_flower", top(p(2, 0, 0)));
    assert_eq!(family(world.state(p(2, 1, 0))), Family::CactusFlower);
}

#[test]
fn cocoa_jigsaw_frogspawn_and_copper_golem_statues() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let who = north();
    // Cocoa on the south face of a jungle log: it faces the log (north).
    world.put(p(0, 1, -1), s("jungle_log"));
    place(
        &mut world,
        &who,
        "cocoa_beans",
        face(p(0, 1, -1), Direction::South),
    );
    let cocoa = world.state(p(0, 1, 0));
    assert_eq!(family(cocoa), Family::Cocoa);
    assert_eq!(get(cocoa, "facing"), Some("north"));
    world.set_block_default(p(0, 1, -1), 0, UpdateFlags::ALL);
    assert_eq!(world.state(p(0, 1, 0)), 0, "the pod drops with its log");
    // Not on stone.
    world.put(p(3, 1, -1), s("stone"));
    assert_eq!(
        place(
            &mut world,
            &who,
            "cocoa_beans",
            face(p(3, 1, -1), Direction::South)
        )
        .result,
        InteractionResult::Fail
    );

    // A jigsaw on a floor faces up with its top away from the player; on a wall, top up.
    let op = Placer {
        op_level: 2,
        ..north()
    };
    place(&mut world, &op, "jigsaw", top(p(5, -1, 0)));
    assert_eq!(
        get(world.state(p(5, 0, 0)), "orientation"),
        Some("up_south")
    );
    world.put(p(5, 1, -2), s("stone"));
    place(
        &mut world,
        &op,
        "jigsaw",
        face(p(5, 1, -2), Direction::South),
    );
    assert_eq!(
        get(world.state(p(5, 1, -1)), "orientation"),
        Some("south_up")
    );

    // Frogspawn lies on a water source only.
    world.put(p(-2, 0, 2), s("water"));
    let spawn = s("frogspawn");
    assert!(super::can_survive(&world, spawn, p(-2, 1, 2)));
    assert!(!super::can_survive(&world, spawn, p(-2, 1, 0)));

    // Copper golem statues face the player, waterlogged in water.
    place(&mut world, &who, "copper_golem_statue", top(p(2, -1, 2)));
    assert_eq!(get(world.state(p(2, 0, 2)), "facing"), Some("south"));
}

/// The rooted dirt roots are popped from the clicked face, which does nothing while
/// `block_drops` is off (`Block.popResource`).
#[test]
fn tilling_rooted_dirt_obeys_block_drops() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    world.context().rules.block_drops = false;
    world.put(p(8, 0, 0), s("rooted_dirt"));
    let mut hoe = item("iron_hoe");
    use_main(
        &mut world,
        &survivor(),
        &mut hoe,
        &ItemStack::EMPTY,
        top(p(8, 0, 0)),
    );
    assert_eq!(world.state(p(8, 0, 0)), s("dirt"));
    assert!(
        !world
            .context()
            .events
            .events()
            .iter()
            .any(|e| matches!(e, WorldEvent::SpawnItem { .. }))
    );
}
