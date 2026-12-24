//! Packed and `DUMMY` block entities of a loaded chunk, through the game loop.

use plank_nbt::Compound;
use plank_ports::{ChunkKey, ChunkLoadResult, LevelId};
use plank_world::LocalPos;

use super::*;

/// A chunk that becomes ready creates the block entities it was stored with packed
/// (`keepPacked`) or as `DUMMY`: a `DUMMY` one fresh from its block, any other from its stored
/// compound. One whose block cannot hold it is dropped, and one of an unknown type stays.
#[test]
fn a_ready_chunk_creates_its_packed_and_dummy_block_entities() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    let (mut state, storage, channel) = state(2);
    let pos = ChunkPos::new(0, 0);
    let stored = [
        ("minecraft:creaking_heart", "DUMMY"),
        ("minecraft:chest", "minecraft:chest"),
        ("minecraft:stone", "DUMMY"),
        ("minecraft:stone", "minecraft:chest"),
        ("minecraft:chest", "plugin:thing"),
    ];
    let mut chunk = Chunk::empty(pos, dimension, 0);
    for (x, (block, id)) in (0..).zip(stored) {
        let block = plank_data::blocks::default_state(block).unwrap();
        chunk.set_block(usize::try_from(x).unwrap(), -60, 0, block);
        let nbt = Compound::new()
            .with("id", id)
            .with("x", x)
            .with("y", -60)
            .with("z", 0)
            .with("CustomName", "Stock")
            .with("keepPacked", true);
        chunk.block_entities_quiet_mut().push_pending(nbt);
    }
    chunk.mark_saved();
    storage.script_chunk(
        ChunkKey::new(LevelId::OVERWORLD, pos),
        ChunkLoadResult::Loaded(Box::new(chunk)),
    );

    let _client = join(&mut state, &storage, &channel, 1, "Alex");
    for _ in 0..20 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }

    let entities = state.world.chunks.get(pos).unwrap().block_entities();
    let at = |x| entities.get(LocalPos::from_block(x, -60, 0));
    let kind = |name| plank_data::registry::id_in_version("minecraft:block_entity_type", name);
    let heart = at(0).expect("the DUMMY creaking heart");
    assert_eq!(Some(heart.kind), kind("minecraft:creaking_heart"));
    let chest = at(1).expect("the packed chest");
    assert_eq!(Some(chest.kind), kind("minecraft:chest"));
    assert_eq!(chest.nbt.string("CustomName"), Some("Stock"));
    assert!(at(2).is_none(), "a DUMMY on a block without a block entity");
    assert!(at(3).is_none(), "a chest on stone");
    assert!(at(4).is_none(), "an unknown type is not created");
    let pending: Vec<_> = entities
        .pending()
        .iter()
        .map(|nbt| nbt.string("id"))
        .collect();
    assert_eq!(pending, [Some("plugin:thing")]);
}
