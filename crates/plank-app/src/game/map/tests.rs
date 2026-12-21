//! Unit tests for the level map store and the update packet.

use plank_game::map::{MapIndex, MapPatch, MapUpdate};
use plank_types::Identifier;

use super::*;

fn overworld() -> Identifier {
    Identifier::parse("minecraft:overworld").unwrap()
}

#[test]
fn creating_maps_takes_ids_from_the_index() {
    let mut maps = Maps::new();
    let mut index = MapIndex::new();
    let first = maps.create(&mut index, 0.0, 0.0, 0, true, false, overworld());
    let second = maps.create(&mut index, 100.0, 0.0, 0, true, false, overworld());
    assert_eq!((first, second), (0, 1));
    assert_eq!(maps.len(), 2);
    assert_eq!(maps.get(second).unwrap().data.scale, 0);
}

/// A map loaded from disk starts with its saved banner and frame markers as decorations
/// (the saved-data constructor adds them), so they are sent to viewers before any tick.
#[test]
fn inserted_maps_restore_their_saved_markers_as_decorations() {
    use plank_game::map::{Banner, Frame, frame_entity_key, frame_key};
    use plank_items::components::scalar::DyeColor;
    use plank_types::BlockPos;

    plank_mojang::testing::install_registries().expect("official server jar");
    let mut data = MapData::fresh(0.0, 0.0, 0, true, false, overworld());
    let banner = Banner {
        pos: BlockPos::new(2, -60, 2),
        color: DyeColor::White,
        name: None,
    };
    data.banners.insert(banner.id(), banner);
    let frame = Frame {
        pos: BlockPos::new(8, -60, 4),
        rotation: 90,
        entity_id: 13,
    };
    data.frames.insert(frame_key(frame.pos), frame);
    let mut maps = Maps::new();
    maps.insert(7, data);
    let runtime = &maps.get(7).unwrap().runtime;
    let banner_deco = runtime
        .decoration("banner-2,-60,2")
        .expect("the saved banner decoration");
    assert_eq!(banner_deco.kind.name(), "minecraft:banner_white");
    assert_eq!((banner_deco.x, banner_deco.y, banner_deco.rot), (4, 4, 8));
    let frame_deco = runtime
        .decoration(&frame_entity_key(13))
        .expect("the saved frame decoration");
    assert_eq!(frame_deco.kind.name(), "minecraft:frame");
    assert_eq!((frame_deco.x, frame_deco.y, frame_deco.rot), (16, 8, 4));
    assert_eq!(runtime.tracked_count(), 2);
}

#[test]
fn dirty_maps_are_handed_over_once() {
    let mut maps = Maps::new();
    let mut index = MapIndex::new();
    let id = maps.create(&mut index, 0.0, 0.0, 0, true, false, overworld());
    maps.get_mut(id).unwrap().data.mark_dirty();
    let dirty = maps.take_dirty();
    assert_eq!(dirty.len(), 1);
    assert_eq!(dirty[0].0, id);
    assert!(maps.take_dirty().is_empty());
}

#[test]
fn a_destroyed_frame_forgets_its_map_markers() {
    use plank_game::map::{Frame, frame_key};
    use plank_types::BlockPos;

    let mut maps = Maps::new();
    let mut index = MapIndex::new();
    let id = maps.create(&mut index, 0.0, 0.0, 0, true, false, overworld());
    let (gone, kept) = (BlockPos::new(4, -60, 4), BlockPos::new(8, -60, 4));
    let entry = maps.get_mut(id).unwrap();
    for (pos, entity_id, rotation) in [(gone, 12, 0), (kept, 13, 90)] {
        entry.data.frames.insert(
            frame_key(pos),
            Frame {
                pos,
                rotation,
                entity_id,
            },
        );
    }
    maps.forget_frame_markers(12);
    let frames = &maps.get(id).unwrap().data.frames;
    assert!(!frames.contains_key(&frame_key(gone)));
    assert!(frames.contains_key(&frame_key(kept)));
}

#[test]
fn update_packets_carry_patches_and_decorations() {
    let update = MapUpdate {
        id: 3,
        scale: 1,
        locked: true,
        decorations: None,
        patch: Some(MapPatch {
            start_x: 2,
            start_y: 4,
            width: 2,
            height: 1,
            colors: vec![1, 2],
        }),
    };
    let packet = update_packet(update);
    assert_eq!(packet.map_id, 3);
    assert_eq!(packet.scale, 1);
    assert!(packet.locked);
    assert!(packet.decorations.is_none());
    let patch = packet.patch.unwrap();
    assert_eq!((patch.start_x, patch.start_y), (2, 4));
    assert_eq!((patch.width, patch.height), (2, 1));
    assert_eq!(patch.colors, vec![1, 2]);
}

// =============================================================================================
// The exploration-map seam
// =============================================================================================

/// A generator that knows one structure position and one biome (the map seam's inputs).
struct MapGenerator {
    structure: plank_types::BlockPos,
    biome: Identifier,
}

impl plank_ports::ChunkGenerator for MapGenerator {
    fn generate(
        &self,
        _pos: ChunkPos,
        _dimension: &'static plank_data::dimension::DimensionType,
    ) -> plank_world::Chunk {
        panic!("an exploration map generates no chunks")
    }

    fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        64
    }

    fn sea_level(&self) -> i32 {
        63
    }

    fn locate_map_structure(
        &self,
        structures: &[Identifier],
        _origin: plank_types::BlockPos,
        _radius: i32,
        _create_reference: bool,
    ) -> Option<plank_types::BlockPos> {
        assert_eq!(
            structures,
            [Identifier::parse("minecraft:village_plains").unwrap()]
        );
        Some(self.structure)
    }

    fn biome_at(&self, _pos: plank_types::BlockPos) -> Option<Identifier> {
        Some(self.biome.clone())
    }
}

#[test]
fn an_exploration_map_is_centred_on_the_structure() {
    use plank_game::exploration::ExplorationMapRequest;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
    plank_mojang::testing::install_registries().expect("official server jar");

    // A biome of the water outline tag, so the preview paints the map.
    let tag = plank_data::tags::registry_tag(
        "minecraft:worldgen/biome",
        "minecraft:water_on_map_outlines",
    )
    .expect("the water outline tag");
    let registry = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .expect("the biome registry");
    let biome =
        Identifier::parse(registry.entry(tag.ids[0]).expect("a tagged biome")).expect("a biome id");

    let mut maps = Maps::new();
    let mut index = MapIndex::new();
    let generator = std::sync::Arc::new(MapGenerator {
        structure: plank_types::BlockPos::new(400, 0, -800),
        biome,
    });
    let seam = MapSeam::new(generator, &mut maps, &mut index, overworld());
    let mut stack = ItemStack::of(
        ItemId::from_name("minecraft:filled_map").expect("filled map"),
        1,
    );
    let request = ExplorationMapRequest {
        structures: &["minecraft:village_plains"],
        decoration: "minecraft:village_plains",
        zoom: 2,
        search_radius: 100,
        skip_existing_chunks: true,
        origin: plank_types::BlockPos::new(0, 64, 0),
    };
    assert!(seam.make_map(&mut stack, &request));
    drop(seam);

    let Some(ComponentValue::Int(id)) = stack.get(ComponentType::MAP_ID) else {
        panic!("no map id: {:?}", stack.get(ComponentType::MAP_ID));
    };
    let entry = maps.get(*id).expect("the map was stored");
    assert_eq!(entry.data.scale, 2);
    // 512-block area around the structure: [192 - 256, 192 + 256) holds 400.
    assert_eq!((entry.data.center_x, entry.data.center_z), (192, -832));
    assert!(entry.data.tracking_position && entry.data.unlimited_tracking);
    assert_eq!(entry.data.dimension, overworld());
    // The watery biome paints the whole interior.
    assert!(entry.data.colors.iter().any(|color| *color != 0));
    // The '+' target decoration on the item, at the structure.
    let Some(ComponentValue::MapDecorations(decorations)) =
        stack.get(ComponentType::MAP_DECORATIONS)
    else {
        panic!("no map decorations");
    };
    let target = decorations.decorations.get("+").expect("the target");
    assert_eq!(
        (target.x, target.z, target.rotation),
        (400.0, -800.0, 180.0)
    );
}

/// The seam reads a map's scale for the crafting rules and allocates the scaled map of a
/// crafted result (`onCraftedBySystem`): the stack gets the new id, the post-processing
/// marker is cleared, and the new data is one scale larger.
#[test]
fn the_seam_reads_scales_and_post_processes_crafted_maps() {
    use plank_items::components::scalar::MapPostProcessing;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    plank_mojang::testing::install_registries().expect("official server jar");
    let mut maps = Maps::new();
    let mut index = MapIndex::with_last(6);
    let id = maps.create(&mut index, 0.0, 0.0, 0, true, false, overworld());
    assert_eq!(id, 7);
    let generator = std::sync::Arc::new(MapGenerator {
        structure: plank_types::BlockPos::new(0, 64, 0),
        biome: overworld(),
    });
    let seam = MapSeam::new(generator, &mut maps, &mut index, overworld());
    assert_eq!(seam.map_scale(7), Some(0));
    assert_eq!(seam.map_scale(99), None);
    let mut stack = ItemStack::of(
        ItemId::from_name("minecraft:filled_map").expect("filled map"),
        1,
    );
    stack.set(ComponentType::MAP_ID, ComponentValue::Int(7));
    stack.set(
        ComponentType::MAP_POST_PROCESSING,
        ComponentValue::Enum(MapPostProcessing::Scale as u8),
    );
    seam.crafted_map_post_process(&mut stack);
    drop(seam);
    assert!(!stack.has(ComponentType::MAP_POST_PROCESSING));
    assert_eq!(
        stack.get(ComponentType::MAP_ID),
        Some(&ComponentValue::Int(8))
    );
    assert_eq!(maps.get(8).expect("the scaled map").data.scale, 1);
}

/// The crafting-table extending recipe accepts a locked map below the largest scale, and
/// its `SCALE` post-processing scales it into a fresh unlocked map (vanilla `scaleMap`
/// does not refuse locked maps; the cartography menu refuses them before ever offering a
/// scale result). The paper is never consumed for the unchanged locked map.
#[test]
fn the_seam_scales_a_locked_map_into_a_fresh_unlocked_one() {
    use plank_items::components::scalar::MapPostProcessing;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    plank_mojang::testing::install_registries().expect("official server jar");
    let mut maps = Maps::new();
    let mut index = MapIndex::with_last(6);
    let id = maps.create(&mut index, 0.0, 0.0, 0, true, false, overworld());
    maps.get_mut(id).unwrap().data.locked = true;
    let generator = std::sync::Arc::new(MapGenerator {
        structure: plank_types::BlockPos::new(0, 64, 0),
        biome: overworld(),
    });
    let seam = MapSeam::new(generator, &mut maps, &mut index, overworld());
    let mut stack = ItemStack::of(
        ItemId::from_name("minecraft:filled_map").expect("filled map"),
        1,
    );
    stack.set(ComponentType::MAP_ID, ComponentValue::Int(7));
    stack.set(
        ComponentType::MAP_POST_PROCESSING,
        ComponentValue::Enum(MapPostProcessing::Scale as u8),
    );
    seam.crafted_map_post_process(&mut stack);
    drop(seam);
    assert!(!stack.has(ComponentType::MAP_POST_PROCESSING));
    assert_eq!(
        stack.get(ComponentType::MAP_ID),
        Some(&ComponentValue::Int(8)),
        "the locked map was not scaled into a fresh map"
    );
    let scaled = &maps.get(8).expect("the scaled map").data;
    assert!(!scaled.locked);
    assert_eq!(scaled.scale, 1);
}
