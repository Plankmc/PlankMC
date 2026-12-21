//! The saved fields of a jigsaw block (`JigsawBlockEntity.saveAdditional` and
//! `loadAdditional`), hand-derived from vanilla: every key, the load defaults (the empty
//! identifiers, the joint from the block's orientation), the fresh entity's defaults, and
//! the front the block state points.

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::*;
use crate::world::BlockWorld;
use crate::world::Direction;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn jigsaw_state(orientation: &str) -> u16 {
    plank_data::blocks::block("minecraft:jigsaw")
        .unwrap()
        .state_with(&[("orientation", orientation)])
        .unwrap()
}

#[test]
fn decode_defaults_match_load() {
    // Every key missing: vanilla's defaults (the empty identifiers, the joint from the
    // block state, `minecraft:air`, zero priorities). The default state faces north, so
    // the joint is aligned.
    let default = plank_data::blocks::default_state("minecraft:jigsaw").unwrap();
    let fields = Fields::decode(&Compound::new(), default);
    assert_eq!(fields.name, "minecraft:empty");
    assert_eq!(fields.target, "minecraft:empty");
    assert_eq!(fields.pool, "minecraft:empty");
    assert_eq!(fields.final_state, "minecraft:air");
    assert_eq!(fields.joint, Joint::Aligned);
    assert_eq!(fields.placement_priority, 0);
    assert_eq!(fields.selection_priority, 0);
}

#[test]
fn fresh_defaults_match_a_new_block_entity() {
    // A new block entity ignores its block's orientation: the joint starts rollable.
    let fields = Fields::fresh();
    assert_eq!(fields.name, "minecraft:empty");
    assert_eq!(fields.target, "minecraft:empty");
    assert_eq!(fields.pool, "minecraft:empty");
    assert_eq!(fields.final_state, "minecraft:air");
    assert_eq!(fields.joint, Joint::Rollable);
    assert_eq!(fields.placement_priority, 0);
    assert_eq!(fields.selection_priority, 0);
    // The fresh fields survive a save/load round trip (the saved joint wins over the
    // state default).
    let mut nbt = Compound::new();
    fields.encode(&mut nbt);
    let default = plank_data::blocks::default_state("minecraft:jigsaw").unwrap();
    assert_eq!(Fields::decode(&nbt, default), fields);
}

#[test]
fn round_trip_keeps_every_field() {
    let mut fields = Fields::fresh();
    fields.name = "minecraft:bottom".to_owned();
    fields.target = "minecraft:top".to_owned();
    fields.pool = "minecraft:village/plains/houses".to_owned();
    fields.final_state = "minecraft:stone".to_owned();
    fields.joint = Joint::Aligned;
    fields.placement_priority = 3;
    fields.selection_priority = -2;
    let mut nbt = Compound::new();
    fields.encode(&mut nbt);
    let default = plank_data::blocks::default_state("minecraft:jigsaw").unwrap();
    assert_eq!(Fields::decode(&nbt, default), fields);

    // The saved key set and types are vanilla's.
    assert_eq!(nbt.string("name"), Some("minecraft:bottom"));
    assert_eq!(nbt.string("target"), Some("minecraft:top"));
    assert_eq!(nbt.string("pool"), Some("minecraft:village/plains/houses"));
    assert_eq!(nbt.string("final_state"), Some("minecraft:stone"));
    assert_eq!(nbt.string("joint"), Some("aligned"));
    assert_eq!(nbt.int("placement_priority"), Some(3));
    assert_eq!(nbt.int("selection_priority"), Some(-2));
}

#[test]
fn decode_joint_follows_the_front_axis() {
    // A missing or unreadable joint takes the block state's: aligned when the front is
    // horizontal, rollable when it is vertical.
    for (orientation, want) in [
        ("north_up", Joint::Aligned),
        ("east_up", Joint::Aligned),
        ("down_east", Joint::Rollable),
        ("up_south", Joint::Rollable),
    ] {
        let state = jigsaw_state(orientation);
        assert_eq!(
            Fields::decode(&Compound::new(), state).joint,
            want,
            "{orientation}"
        );
        let bad = Compound::new().with("joint", "sideways");
        assert_eq!(Fields::decode(&bad, state).joint, want, "{orientation}");
    }
    // The serialized names decode either way.
    let state = jigsaw_state("north_up");
    assert_eq!(
        Fields::decode(&Compound::new().with("joint", "rollable"), state).joint,
        Joint::Rollable
    );
    assert_eq!(
        Fields::decode(&Compound::new().with("joint", "aligned"), state).joint,
        Joint::Aligned
    );
}

#[test]
fn decode_identifiers_fall_back_to_empty() {
    // The identifier codecs: a bare path gains the default namespace, an unparsable or
    // non-string value is the empty pool/name.
    let state = jigsaw_state("north_up");
    for (key, value, want) in [
        ("name", "bottom", "minecraft:bottom"),
        ("name", "test:top", "test:top"),
        ("name", "HAS SPACE", "minecraft:empty"),
        ("name", "a:b:c", "minecraft:empty"),
        ("target", "top", "minecraft:top"),
        (
            "pool",
            "village/plains/houses",
            "minecraft:village/plains/houses",
        ),
        ("pool", "BAD", "minecraft:empty"),
    ] {
        let fields = Fields::decode(&Compound::new().with(key, value), state);
        let got = match key {
            "name" => &fields.name,
            "target" => &fields.target,
            _ => &fields.pool,
        };
        assert_eq!(got, want, "{key}={value}");
    }
    let fields = Fields::decode(&Compound::new().with("name", 7), state);
    assert_eq!(fields.name, "minecraft:empty");
}

#[test]
fn front_and_top_facing_read_the_orientation() {
    assert_eq!(front_facing(jigsaw_state("north_up")), Direction::North);
    assert_eq!(top_facing(jigsaw_state("north_up")), Direction::Up);
    assert_eq!(front_facing(jigsaw_state("down_east")), Direction::Down);
    assert_eq!(top_facing(jigsaw_state("down_east")), Direction::East);
    assert_eq!(front_facing(jigsaw_state("west_up")), Direction::West);
    assert_eq!(front_facing(jigsaw_state("up_south")), Direction::Up);
    assert!(is_jigsaw_block(jigsaw_state("north_up")));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    assert!(!is_jigsaw_block(stone));
}

/// A freshly placed jigsaw carries the full vanilla field set.
#[test]
fn placed_block_entity_has_fresh_fields() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    let state = jigsaw_state("east_up");
    assert!(world.set_block_default(pos, state, UpdateFlags::ALL));
    let entity = world.block_entity(pos).expect("a block entity");
    assert_eq!(Fields::decode(&entity.nbt, state), Fields::fresh());
    assert_eq!(entity.nbt.string("name"), Some("minecraft:empty"));
    assert_eq!(entity.nbt.string("joint"), Some("rollable"));
    assert_eq!(entity.nbt.string("final_state"), Some("minecraft:air"));
    assert_eq!(entity.nbt.int("placement_priority"), Some(0));
    assert_eq!(
        entity.nbt.get("components"),
        Some(&Tag::Compound(Compound::new()))
    );
}
