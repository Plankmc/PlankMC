//! Unit tests for the map data, its codecs and the colour scan.

use std::collections::{BTreeMap, HashMap};

use plank_data::map_color::{Brightness, MapColor};
use plank_items::components::nbt::{MapDecoration as ItemMapDecoration, MapDecorations};
use plank_items::components::scalar::DyeColor;
use plank_items::components::text::Text;
use plank_items::registry::{MapDecorationTypes, Ref};
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Identifier, TextComponent};

use super::*;

fn id(name: &str) -> Identifier {
    Identifier::parse(name).unwrap()
}

#[test]
fn map_size_constants_agree() {
    assert_eq!(usize::try_from(MAP_SIZE_I32).unwrap(), MAP_SIZE);
    assert_eq!(MAP_PIXELS, MAP_SIZE * MAP_SIZE);
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

/// A world of stored blocks and column heights.
struct TestWorld {
    has_ceiling: bool,
    min_y: i32,
    game_time: i64,
    blocks: HashMap<(i32, i32, i32), u16>,
    heights: HashMap<(i32, i32), i32>,
    banners: HashMap<BlockPos, Banner>,
}

impl TestWorld {
    fn new() -> Self {
        Self {
            has_ceiling: false,
            min_y: -64,
            game_time: 0,
            blocks: HashMap::new(),
            heights: HashMap::new(),
            banners: HashMap::new(),
        }
    }

    fn with(mut self, x: i32, y: i32, z: i32, state: u16) -> Self {
        self.blocks.insert((x, y, z), state);
        self.heights.insert(
            (x, z),
            y.max(self.heights.get(&(x, z)).copied().unwrap_or(-65)),
        );
        self
    }

    fn flat(state: u16) -> Self {
        let mut world = Self::new();
        for x in -128..128 {
            for z in -128..128 {
                world = world.with(x, 0, z, state);
            }
        }
        world
    }
}

impl MapWorld for TestWorld {
    fn has_ceiling(&self) -> bool {
        self.has_ceiling
    }
    fn min_y(&self) -> i32 {
        self.min_y
    }
    fn game_time(&self) -> i64 {
        self.game_time
    }
    fn chunk(&self, _chunk_x: i32, _chunk_z: i32) -> Option<bool> {
        Some(false)
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.heights.get(&(x, z)).copied().unwrap_or(self.min_y - 1)
    }
    fn block_state(&self, x: i32, y: i32, z: i32) -> u16 {
        self.blocks.get(&(x, y, z)).copied().unwrap_or(0)
    }
    fn banner(&self, pos: BlockPos) -> Option<Banner> {
        self.banners.get(&pos).cloned()
    }
}

fn flat_map() -> MapData {
    MapData::fresh(0.0, 0.0, 0, true, false, id("minecraft:overworld"))
}

#[test]
fn fresh_maps_snap_to_the_area_grid() {
    let map = MapData::fresh(0.0, 0.0, 0, true, false, id("minecraft:overworld"));
    assert_eq!((map.center_x, map.center_z), (0, 0));
    let map = MapData::fresh(100.0, -100.0, 0, true, false, id("minecraft:overworld"));
    assert_eq!((map.center_x, map.center_z), (128, -128));
    // Scale 1: 256 blocks per area, centred on 64.
    let map = MapData::fresh(0.0, 0.0, 1, true, false, id("minecraft:overworld"));
    assert_eq!((map.center_x, map.center_z), (64, 64));
    assert_eq!(map.colors.len(), MAP_PIXELS);
    assert!(!map.locked);
}

/// Storing new saved data marks it dirty (vanilla `SavedDataStorage.set`), so a fresh,
/// scaled or locked map is written on the next save even if nothing painted it yet; a map
/// read back from disk starts clean.
#[test]
fn fresh_scaled_and_locked_maps_start_dirty() {
    assert!(flat_map().is_dirty());
    assert!(flat_map().scaled().is_dirty());
    assert!(flat_map().locked().is_dirty());
    let read = MapData::from_nbt(&flat_map().to_nbt()).unwrap();
    assert!(!read.is_dirty());
}

#[test]
fn fresh_maps_offset_before_the_area_division() {
    // The 64 offset lands before the division on each axis, then the centre is the
    // area index times the span, plus half the span, minus 64.
    let map = MapData::fresh(-65.0, 63.0, 0, true, false, id("minecraft:overworld"));
    assert_eq!((map.center_x, map.center_z), (-128, 0));
    let map = MapData::fresh(0.0, 0.0, 2, true, false, id("minecraft:overworld"));
    assert_eq!((map.center_x, map.center_z), (192, 192));
}

#[test]
fn a_clean_viewer_starts_a_new_dirty_rectangle() {
    let mut runtime = MapRuntime::new();
    let viewer = runtime.viewer(1);
    viewer.mark_colors_dirty(10, 20);
    viewer.mark_colors_dirty(5, 30);
    assert_eq!(
        (viewer.min_x, viewer.min_y, viewer.max_x, viewer.max_y),
        (0, 0, 127, 127),
        "a fresh viewer expands the whole-image rectangle"
    );
    // Take the full patch so the rectangle is clean, then two updates merge.
    let mut map = flat_map();
    runtime.next_update(&map, 0, 1).unwrap();
    map.set_color(&mut runtime, 10, 20, 1);
    map.set_color(&mut runtime, 5, 30, 2);
    let viewer = runtime.viewer_mut(1).unwrap();
    assert!(viewer.dirty_data);
    assert_eq!(
        (viewer.min_x, viewer.min_y, viewer.max_x, viewer.max_y),
        (5, 20, 10, 30)
    );
}

#[test]
fn rotation_rounds_yaw_and_spins_in_the_nether() {
    let overworld = flat_map();
    let world = TestWorld::new();
    // Yaw is pushed 8 degrees away from zero, scaled by 16/360 and truncated.
    for (yaw, expected) in [
        (0.0, 0),
        (90.0, 4),
        (180.0, 8),
        (359.0, 16),
        (-90.0, -4),
        (-180.0, -8),
    ] {
        assert_eq!(
            calculate_rotation(&overworld, Some(&world), yaw),
            expected,
            "yaw {yaw}"
        );
    }
    // In the nether the rotation comes from the game time divided by ten (integer
    // division) through the wrapping polynomial, shifted and masked to four bits.
    let nether = MapData::fresh(0.0, 0.0, 0, true, false, id("minecraft:the_nether"));
    let mut world = TestWorld::new();
    for (time, expected) in [
        (0, 0),
        (9, 0),
        (10, 3),
        (19, 3),
        (12345, 0),
        (123_456_789, 11),
        (-1000, 8),
    ] {
        world.game_time = time;
        assert_eq!(
            calculate_rotation(&nether, Some(&world), 0.0),
            expected,
            "time {time}"
        );
    }
    // Without a world the nether branch does not run.
    assert_eq!(calculate_rotation(&nether, None, 90.0), 4);
}

#[test]
fn scale_is_clamped() {
    let map = MapData::fresh(0.0, 0.0, 9, true, false, id("minecraft:overworld"));
    assert_eq!(map.scale, MAX_SCALE);
    let map = MapData::fresh(0.0, 0.0, -3, true, false, id("minecraft:overworld"));
    assert_eq!(map.scale, 0);
}

#[test]
fn saved_data_round_trips() {
    let mut map = flat_map();
    map.colors[3 + 4 * MAP_SIZE] = 45;
    map.tracking_position = false;
    map.unlimited_tracking = true;
    map.locked = true;
    let banner = Banner {
        pos: BlockPos::new(1, 2, 3),
        color: DyeColor::Red,
        name: Some(Text::literal("home")),
    };
    map.banners.insert(banner.id(), banner);
    let frame = Frame {
        pos: BlockPos::new(4, 5, 6),
        rotation: 90,
        entity_id: 7,
    };
    map.frames.insert(frame.id(), frame);
    map.mark_saved();
    let tag = map.to_nbt();
    let read = MapData::from_nbt(&tag).unwrap();
    assert_eq!(read, map);
    assert_eq!(read.colors[3 + 4 * MAP_SIZE], 45);
    assert_eq!(read.banners.len(), 1);
    assert_eq!(read.frames.len(), 1);
}

#[test]
fn saved_data_defaults_follow_vanilla() {
    let mut tag = Compound::new();
    tag.insert("dimension", Tag::String("minecraft:overworld".to_owned()));
    tag.insert("xCenter", Tag::Int(10));
    tag.insert("zCenter", Tag::Int(-10));
    let map = MapData::from_nbt(&tag).unwrap();
    assert_eq!(map.scale, 0);
    assert!(map.tracking_position);
    assert!(!map.unlimited_tracking);
    assert!(!map.locked);
    assert_eq!(map.colors, vec![0; MAP_PIXELS]);
    assert!(MapData::from_nbt(&Compound::new()).is_err());
}

#[test]
fn a_white_banner_is_saved_without_a_color() {
    let mut map = flat_map();
    let banner = Banner {
        pos: BlockPos::new(1, 2, 3),
        color: DyeColor::White,
        name: None,
    };
    map.banners.insert(banner.id(), banner);
    let tag = map.to_nbt();
    let saved = tag.list("banners").unwrap()[0].as_compound().unwrap();
    assert!(saved.get("color").is_none());
    assert_eq!(MapData::from_nbt(&tag).unwrap().banners, map.banners);
}

#[test]
fn saved_data_writes_only_non_default_fields() {
    let tag = flat_map().to_nbt();
    for key in [
        "scale",
        "trackingPosition",
        "unlimitedTracking",
        "locked",
        "banners",
        "frames",
    ] {
        assert!(tag.get(key).is_none(), "{key} is written at its default");
    }
    for key in ["dimension", "xCenter", "zCenter", "colors"] {
        assert!(tag.get(key).is_some(), "{key} is missing");
    }
    let mut map = flat_map();
    map.scale = 3;
    map.tracking_position = false;
    map.unlimited_tracking = true;
    map.locked = true;
    let tag = map.to_nbt();
    assert_eq!(tag.byte("scale"), Some(3));
    assert_eq!(tag.byte("trackingPosition"), Some(0));
    assert_eq!(tag.byte("unlimitedTracking"), Some(1));
    assert_eq!(tag.byte("locked"), Some(1));
}

#[test]
fn the_id_counter_starts_at_minus_one_and_wraps() {
    let mut index = MapIndex::new();
    assert_eq!(index.last(), -1);
    assert_eq!(index.next_id(), 0);
    assert_eq!(index.next_id(), 1);
    let mut maxed = MapIndex::with_last(i32::MAX);
    assert_eq!(maxed.next_id(), i32::MIN);
    assert_eq!(MapIndex::from_nbt(&Compound::new()).last(), -1);
    let round = MapIndex::from_nbt(&MapIndex::with_last(42).to_nbt());
    assert_eq!(round.last(), 42);
}

#[test]
fn locking_and_scaling() {
    let mut map = flat_map();
    map.colors[0] = 7;
    let banner = Banner {
        pos: BlockPos::new(1, 2, 3),
        color: DyeColor::White,
        name: None,
    };
    map.banners.insert(banner.id(), banner);
    map.frames.insert(
        frame_key(BlockPos::new(1, 2, 3)),
        Frame {
            pos: BlockPos::new(1, 2, 3),
            rotation: 0,
            entity_id: 1,
        },
    );
    let locked = map.locked();
    assert!(locked.locked);
    assert_eq!(locked.colors[0], 7);
    assert_eq!(locked.banners.len(), 1);
    assert!(locked.frames.is_empty());
    let scaled = map.scaled();
    assert_eq!(scaled.scale, 1);
    // `createFresh` re-snaps the centre for the larger scale: scale 1 centres areas on 64.
    assert_eq!((scaled.center_x, scaled.center_z), (64, 64));
    assert_eq!(scaled.colors, vec![0; MAP_PIXELS]);
}

#[test]
fn the_scan_paints_the_surface() {
    let world = TestWorld::flat(state("minecraft:stone"));
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    map.update_colors(&mut runtime, 1, 0.0, 0.0, &world);
    // Stone: colour 11, normal brightness: 11 << 2 | 1.
    assert_eq!(map.color(64, 64), Some(45));
    assert!(map.is_dirty());
}

#[test]
fn water_is_shaded_by_depth() {
    let mut world = TestWorld::new();
    for x in -128..128 {
        for z in -128..128 {
            world = world.with(x, 0, z, state("minecraft:stone"));
            world = world.with(x, 1, z, state("minecraft:water"));
            world = world.with(x, 2, z, state("minecraft:water"));
        }
    }
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    map.update_colors(&mut runtime, 1, 0.0, 0.0, &world);
    let color = map.color(64, 64).unwrap();
    assert_eq!(color >> 2, MapColor::WATER.id());
    // Depth 2: 0.2 (even) or 0.4 (odd), both high brightness.
    assert_eq!(color & 3, Brightness::High.id());
}

#[test]
fn a_nether_map_uses_the_ceiling_colours() {
    let world = TestWorld {
        has_ceiling: true,
        ..TestWorld::flat(state("minecraft:netherrack"))
    };
    let mut map = MapData::fresh(0.0, 0.0, 0, true, false, id("minecraft:the_nether"));
    let mut runtime = MapRuntime::new();
    map.update_colors(&mut runtime, 1, 0.0, 0.0, &world);
    let color = map.color(64, 64).unwrap();
    assert!(color >> 2 == 10 || color >> 2 == 11, "dirt or stone");
}

#[test]
fn players_are_tracked_as_decorations() {
    let world = TestWorld::flat(state("minecraft:stone"));
    let map = flat_map();
    let mut runtime = MapRuntime::new();
    let mut holders = HashMap::new();
    holders.insert(
        1,
        HolderFacts {
            name: "Steve".to_owned(),
            dimension: id("minecraft:overworld"),
            x: 0.0,
            y: 0.0,
            z: 0.0,
            yaw: 0.0,
            removed: false,
            carried_maps: vec![0],
            invisible_equipment: false,
        },
    );
    let mut map = map;
    map.tick_carried_by(&mut runtime, 0, 1, None, None, &holders, &world);
    let decoration = runtime.decoration("Steve").unwrap();
    assert_eq!(decoration.kind, DecorationType::player());
    assert_eq!((decoration.x, decoration.y), (0, 0));
    assert_eq!(decoration.rot, 0);
    // Dropping the map removes it.
    holders.get_mut(&1).unwrap().carried_maps.clear();
    map.tick_carried_by(&mut runtime, 0, 1, None, None, &holders, &world);
    assert!(runtime.decoration("Steve").is_none());
}

/// When a holder disconnects (no longer in the lookup) while another player keeps ticking
/// the map, the departed player's marker decoration goes with their viewer record.
#[test]
fn a_disconnected_players_marker_is_removed() {
    let world = TestWorld::flat(state("minecraft:stone"));
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    let mut holders = HashMap::new();
    holders.insert(
        1,
        HolderFacts {
            name: "Steve".to_owned(),
            carried_maps: vec![0],
            ..holder(0.0, 0.0, 0.0)
        },
    );
    holders.insert(2, holder(10.0, 10.0, 0.0));
    // Each holder ticks the map once (as their own inventory tick would), so both are
    // viewers with markers.
    map.tick_carried_by(&mut runtime, 0, 1, None, None, &holders, &world);
    map.tick_carried_by(&mut runtime, 0, 2, None, None, &holders, &world);
    assert!(runtime.decoration("Steve").is_some());
    assert!(runtime.decoration("Alex").is_some());
    holders.remove(&2);
    map.tick_carried_by(&mut runtime, 0, 1, None, None, &holders, &world);
    assert!(
        runtime.decoration("Alex").is_none(),
        "the departed player's marker stayed"
    );
    assert!(runtime.decoration("Steve").is_some());
    assert!(runtime.viewers().iter().all(|v| v.id != 2));
}

fn holder(x: f64, z: f64, yaw: f32) -> HolderFacts {
    HolderFacts {
        name: "Alex".to_owned(),
        dimension: id("minecraft:overworld"),
        x,
        y: 0.0,
        z,
        yaw,
        removed: false,
        carried_maps: vec![0],
        invisible_equipment: false,
    }
}

#[test]
fn decorations_are_clamped_and_rotated() {
    let world = TestWorld::flat(state("minecraft:stone"));
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    let mut holders = HashMap::new();
    holders.insert(1, holder(400.0, 0.0, -90.0));
    map.tick_carried_by(&mut runtime, 0, 1, None, None, &holders, &world);
    // Far outside 320: no decoration for a normal map.
    assert!(runtime.decoration("Alex").is_none());
}

#[test]
fn players_off_the_map_get_a_marker() {
    let world = TestWorld::flat(state("minecraft:stone"));
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    let mut holders = HashMap::new();
    holders.insert(1, holder(100.0, 0.0, 0.0));
    map.tick_carried_by(&mut runtime, 0, 1, None, None, &holders, &world);
    let decoration = runtime.decoration("Alex").unwrap();
    assert_eq!(decoration.kind.name(), "minecraft:player_off_map");
    // Unlimited tracking keeps far players as off-limits markers.
    map.unlimited_tracking = true;
    holders.insert(1, holder(1000.0, 0.0, 0.0));
    map.tick_carried_by(&mut runtime, 0, 1, None, None, &holders, &world);
    assert_eq!(
        runtime.decoration("Alex").unwrap().kind.name(),
        "minecraft:player_off_limits"
    );
}

#[test]
fn frames_are_markers() {
    let world = TestWorld::flat(state("minecraft:stone"));
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    let holders = HashMap::from([(1, holder(0.0, 0.0, 0.0))]);
    let frame = FrameFacts {
        pos: BlockPos::new(5, 6, 7),
        rotation: 90,
        entity_id: 12,
    };
    map.tick_carried_by(&mut runtime, 0, 1, None, Some(frame), &holders, &world);
    assert_eq!(map.frames.len(), 1);
    let decoration = runtime.decoration(&frame_entity_key(12)).unwrap();
    assert_eq!(decoration.kind, DecorationType::frame());
    assert_eq!(decoration.rot, 4); // (90 + 8) * 16 / 360 = 4.35 -> 4
    map.removed_from_frame(&mut runtime, frame.pos, 12);
    assert!(runtime.decoration(&frame_entity_key(12)).is_none());
    assert!(map.frames.is_empty());
}

#[test]
fn banners_can_be_toggled() {
    let mut world = TestWorld::flat(state("minecraft:stone"));
    let pos = BlockPos::new(2, 1, 3);
    world.banners.insert(
        pos,
        Banner {
            pos,
            color: DyeColor::Blue,
            name: None,
        },
    );
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    assert!(map.toggle_banner(&mut runtime, &world, pos));
    let banner = map.banners.values().next().unwrap();
    assert_eq!(
        runtime.decoration(&banner.id()).unwrap().kind.name(),
        "minecraft:banner_blue"
    );
    assert!(map.toggle_banner(&mut runtime, &world, pos));
    assert!(map.banners.is_empty());
    assert!(runtime.decorations().next().is_none());
    // A changed banner is dropped by the scan's check.
    world.banners.insert(
        pos,
        Banner {
            pos,
            color: DyeColor::Red,
            name: None,
        },
    );
    assert!(map.toggle_banner(&mut runtime, &world, pos));
    world.banners.remove(&pos);
    map.check_banners(&mut runtime, &world, 2, 3);
    assert!(map.banners.is_empty());
}

#[test]
fn an_out_of_range_banner_is_never_looked_up() {
    let mut world = TestWorld::flat(state("minecraft:stone"));
    let pos = BlockPos::new(100, 1, 0);
    world.banners.insert(
        pos,
        Banner {
            pos,
            color: DyeColor::Blue,
            name: None,
        },
    );
    let mut map = flat_map();
    map.mark_saved();
    let mut runtime = MapRuntime::new();
    assert!(!map.toggle_banner(&mut runtime, &world, pos));
    assert!(map.banners.is_empty());
    assert!(!map.is_dirty());
    assert!(runtime.decorations().next().is_none());
}

#[test]
fn static_decorations_apply_once() {
    let world = TestWorld::flat(state("minecraft:stone"));
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    let holders = HashMap::from([(1, holder(0.0, 0.0, 0.0))]);
    let mut decorations = MapDecorations::default();
    decorations.decorations.insert(
        "mansion".to_owned(),
        ItemMapDecoration {
            kind: Ref::<MapDecorationTypes>::from_name("minecraft:mansion").unwrap(),
            x: 40.0,
            z: -40.0,
            rotation: 180.0,
        },
    );
    map.tick_carried_by(
        &mut runtime,
        0,
        1,
        Some(&decorations),
        None,
        &holders,
        &world,
    );
    assert_eq!(
        runtime.decoration("mansion").unwrap().kind.name(),
        "minecraft:mansion"
    );
    // Only the player marker counts toward the tracked-decoration limit; the mansion does not.
    assert_eq!(runtime.tracked_count(), 1);
}

#[test]
fn updates_carry_the_dirty_patch_and_decorations() {
    let world = TestWorld::flat(state("minecraft:stone"));
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    let holders = HashMap::from([(1, holder(0.0, 0.0, 0.0))]);
    map.tick_carried_by(&mut runtime, 0, 1, None, None, &holders, &world);
    map.update_colors(&mut runtime, 1, 0.0, 0.0, &world);
    let update = runtime.next_update(&map, 3, 1).unwrap();
    assert_eq!(update.id, 3);
    assert_eq!(update.scale, 0);
    assert!(!update.locked);
    assert!(update.patch.is_some());
    assert_eq!(update.decorations.unwrap().len(), 1);
    // Nothing new: no packet.
    assert!(runtime.next_update(&map, 3, 1).is_none());
}

#[test]
fn decorations_wait_for_the_fifth_dirty_attempt() {
    let map = flat_map();
    let mut runtime = MapRuntime::new();
    runtime.viewer(1);
    // The first attempt (tick 0) sends decorations with the full patch.
    let first = runtime.next_update(&map, 0, 1).unwrap();
    assert!(first.decorations.is_some() && first.patch.is_some());
    runtime.mark_decorations_dirty();
    // Attempts at ticks 1 to 4 advance the tick but send nothing.
    for _ in 0..4 {
        assert!(runtime.next_update(&map, 0, 1).is_none());
        let viewer = runtime.viewer_mut(1).unwrap();
        assert!(viewer.dirty_decorations, "still waiting for its tick");
    }
    // Tick 5 sends the decorations again, with no patch (nothing is dirty).
    let fifth = runtime.next_update(&map, 0, 1).unwrap();
    assert!(fifth.decorations.is_some());
    assert!(fifth.patch.is_none());
    assert!(!runtime.viewer_mut(1).unwrap().dirty_decorations);
    // A clean tick does not advance: the next attempt is again tick 6, not a multiple of 5
    // (and with nothing dirty there is no packet at all).
    assert!(runtime.next_update(&map, 0, 1).is_none());
    assert_eq!(runtime.viewer_mut(1).unwrap().tick, 6);
}

#[test]
fn patches_keep_the_rectangle() {
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    runtime.viewer(1);
    // The first update is the whole image; the patch below is what changed after it.
    assert!(runtime.next_update(&map, 0, 1).unwrap().patch.is_some());
    map.set_color(&mut runtime, 4, 6, 9);
    map.set_color(&mut runtime, 2, 8, 7);
    let patch = runtime.next_update(&map, 0, 1).unwrap().patch.unwrap();
    assert_eq!((patch.start_x, patch.start_y), (2, 6));
    assert_eq!((patch.width, patch.height), (3, 3));
    // Row-major: (2,6)=0 (3,6)=0 (4,6)=9, (2,7)=0 ..., (2,8)=7.
    assert_eq!(patch.colors[2], 9);
    assert_eq!(patch.colors[2 * 3], 7);
}

#[test]
fn target_decorations_go_on_the_item() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut stack = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:filled_map").unwrap(),
        1,
    );
    let kind = DecorationType::from_name("minecraft:red_x").unwrap();
    MapData::add_target_decoration(&mut stack, BlockPos::new(9, 70, -9), "x", kind);
    let Some(ComponentValue::MapDecorations(decorations)) =
        stack.get(ComponentType::MAP_DECORATIONS)
    else {
        panic!("no decorations component");
    };
    let entry = &decorations.decorations["x"];
    assert_eq!(entry.kind.name(), "minecraft:red_x");
    assert_eq!((entry.x, entry.z), (9.0, -9.0));
    assert_eq!(entry.rotation, 180.0);
}

#[test]
fn decoration_types_track_like_vanilla() {
    for (name, tracks) in [
        ("minecraft:player", true),
        ("minecraft:frame", true),
        ("minecraft:red_marker", true),
        ("minecraft:blue_marker", true),
        ("minecraft:target_x", false),
        ("minecraft:player_off_map", true),
        ("minecraft:player_off_limits", true),
        ("minecraft:mansion", false),
        ("minecraft:banner_white", true),
        ("minecraft:red_x", false),
    ] {
        assert_eq!(
            DecorationType::from_name(name).unwrap().tracks_count(),
            tracks,
            "{name}"
        );
    }
}

#[test]
fn a_full_viewer_sends_the_map_once() {
    let mut map = flat_map();
    let mut runtime = MapRuntime::new();
    let viewer = runtime.viewer(7);
    assert_eq!(viewer.id, 7);
    let patch = runtime.next_update(&map, 0, 7).unwrap().patch.unwrap();
    assert_eq!((patch.width, patch.height), (128, 128));
    map.set_color(&mut runtime, 0, 0, 1);
    assert!(runtime.next_update(&map, 0, 7).unwrap().patch.is_some());
    assert!(runtime.remove_viewer(7));
    assert!(runtime.next_update(&map, 0, 7).is_none());
}

#[test]
fn text_components_round_trip_in_banner_names() {
    let banner = Banner {
        pos: BlockPos::new(0, 0, 0),
        color: DyeColor::Lime,
        name: Some(Text::Component(TextComponent::text("hi"))),
    };
    let read = Banner::from_nbt(&banner.to_nbt()).unwrap();
    assert_eq!(read, banner);
    let mut markers: BTreeMap<String, Banner> = BTreeMap::new();
    markers.insert(read.id(), read);
    assert_eq!(markers.len(), 1);
}

/// The spruce wall hanging sign is wood-coloured in 26.3 and podzol-coloured, like the
/// standing one, in 26.4.
fn spruce_wall_hanging_sign_paints(version: plank_data::GameVersion, colour: u8) {
    plank_data::game_data::with_version(version, || {
        let world = TestWorld::flat(state("minecraft:spruce_wall_hanging_sign"));
        let mut map = flat_map();
        let mut runtime = MapRuntime::new();
        map.update_colors(&mut runtime, 1, 0.0, 0.0, &world);
        assert_eq!(
            map.color(64, 64).map(|packed| packed >> 2),
            Some(colour),
            "{version}"
        );
    });
}

#[test]
fn a_spruce_wall_hanging_sign_is_wood_coloured_in_26_3() {
    spruce_wall_hanging_sign_paints(plank_data::GameVersion::V26_3, 13);
}

#[test]
fn a_spruce_wall_hanging_sign_is_podzol_coloured_in_26_4() {
    spruce_wall_hanging_sign_paints(plank_data::GameVersion::V26_4, 34);
}
