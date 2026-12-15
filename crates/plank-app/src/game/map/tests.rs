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
