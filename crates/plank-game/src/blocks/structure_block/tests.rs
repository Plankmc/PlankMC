//! The saved fields of a structure block (`StructureBlockEntity.saveAdditional` and
//! `loadAdditional`), hand-derived from vanilla: every key, the load defaults and clamps,
//! the legacy enum names, the name parsing, and the fresh entity of each block mode.

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::*;
use crate::entity::events::EntityEvent;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn state(mode: &str) -> u16 {
    plank_data::blocks::block("minecraft:structure_block")
        .unwrap()
        .state_with(&[("mode", mode)])
        .unwrap()
}

#[test]
fn decode_defaults_match_load() {
    // Every key missing: vanilla's defaults (posY 1, mode DATA, entities ignored,
    // bounding box shown, integrity 1).
    let fields = Fields::decode(&Compound::new());
    assert_eq!(fields.name, "");
    assert_eq!(fields.author, "");
    assert_eq!(fields.metadata, "");
    assert_eq!(fields.pos, (0, 1, 0));
    assert_eq!(fields.size, (0, 0, 0));
    assert_eq!(fields.rotation, Rotation::None);
    assert_eq!(fields.mirror, Mirror::None);
    assert_eq!(fields.mode, Mode::Data);
    assert!(fields.ignore_entities);
    assert!(!fields.strict);
    assert!(!fields.powered);
    assert!(!fields.show_air);
    assert!(fields.show_bounding_box);
    assert_eq!(fields.integrity, 1.0);
    assert_eq!(fields.seed, 0);
    assert!(!fields.has_structure_name());
}

#[test]
fn fresh_defaults_match_a_new_block_entity() {
    // A fresh entity takes its mode from its block (the default state is LOAD).
    assert_eq!(mode_of(state("load")), Mode::Load);
    assert_eq!(mode_of(state("save")), Mode::Save);
    assert_eq!(mode_of(state("corner")), Mode::Corner);
    assert_eq!(mode_of(state("data")), Mode::Data);
    for mode in [Mode::Save, Mode::Load, Mode::Corner, Mode::Data] {
        let fields = Fields::fresh(mode);
        assert_eq!(fields.mode, mode);
        assert_eq!(fields.pos, (0, 1, 0));
        assert_eq!(fields.size, (0, 0, 0));
        assert!(fields.ignore_entities);
        assert!(fields.show_bounding_box);
        assert_eq!(fields.integrity, 1.0);
        assert_eq!(fields.seed, 0);
        // The fresh fields survive a save/load round trip (mode included).
        let mut nbt = Compound::new();
        fields.encode(&mut nbt);
        assert_eq!(Fields::decode(&nbt), fields);
    }
}

#[test]
fn round_trip_keeps_every_field() {
    let mut fields = Fields::fresh(Mode::Load);
    fields.name = "minecraft:example".to_owned();
    fields.author = "Alpha".to_owned();
    fields.metadata = "tag".to_owned();
    fields.pos = (-3, 4, 5);
    fields.size = (6, 7, 8);
    fields.rotation = Rotation::Clockwise90;
    fields.mirror = Mirror::LeftRight;
    fields.mode = Mode::Save;
    fields.ignore_entities = false;
    fields.strict = true;
    fields.powered = true;
    fields.show_air = true;
    fields.show_bounding_box = false;
    fields.integrity = 0.25;
    fields.seed = -42;
    let mut nbt = Compound::new();
    fields.encode(&mut nbt);
    assert_eq!(Fields::decode(&nbt), fields);

    // The saved key set and types are vanilla's.
    assert_eq!(nbt.string("name"), Some("minecraft:example"));
    assert_eq!(nbt.string("author"), Some("Alpha"));
    assert_eq!(nbt.string("metadata"), Some("tag"));
    assert_eq!(nbt.int("posX"), Some(-3));
    assert_eq!(nbt.int("posY"), Some(4));
    assert_eq!(nbt.int("posZ"), Some(5));
    assert_eq!(nbt.int("sizeX"), Some(6));
    assert_eq!(nbt.int("sizeY"), Some(7));
    assert_eq!(nbt.int("sizeZ"), Some(8));
    assert_eq!(nbt.string("rotation"), Some("CLOCKWISE_90"));
    assert_eq!(nbt.string("mirror"), Some("LEFT_RIGHT"));
    assert_eq!(nbt.string("mode"), Some("SAVE"));
    assert_eq!(nbt.get("ignoreEntities"), Some(&Tag::Byte(0)));
    assert_eq!(nbt.get("strict"), Some(&Tag::Byte(1)));
    assert_eq!(nbt.get("powered"), Some(&Tag::Byte(1)));
    assert_eq!(nbt.get("showair"), Some(&Tag::Byte(1)));
    assert_eq!(nbt.get("showboundingbox"), Some(&Tag::Byte(0)));
    assert_eq!(nbt.float("integrity"), Some(0.25));
    assert_eq!(nbt.long("seed"), Some(-42));
}

#[test]
fn decode_clamps_pos_and_size() {
    let nbt = Compound::new()
        .with("posX", 100)
        .with("posY", -100)
        .with("posZ", 48)
        .with("sizeX", -5)
        .with("sizeY", 99)
        .with("sizeZ", 0);
    let fields = Fields::decode(&nbt);
    assert_eq!(fields.pos, (48, -48, 48));
    assert_eq!(fields.size, (0, 48, 0));
}

#[test]
fn decode_validates_the_legacy_enum_names() {
    // The legacy codecs read the enum constant names; anything else takes the default.
    for (key, value, want) in [
        ("rotation", "CLOCKWISE_180", "180"),
        ("rotation", "counterclockwise_90", "none"),
        ("rotation", "sideways", "none"),
        ("mirror", "FRONT_BACK", "front_back"),
        ("mirror", "front_back", "none"),
        ("mode", "CORNER", "corner"),
        ("mode", "corner", "data"),
        ("mode", "LOAD", "load"),
    ] {
        let fields = Fields::decode(&Compound::new().with(key, value));
        let got = match (key, want) {
            ("rotation", "180") => fields.rotation == Rotation::Clockwise180,
            ("rotation", _) => fields.rotation == Rotation::None,
            ("mirror", "front_back") => fields.mirror == Mirror::FrontBack,
            ("mirror", _) => fields.mirror == Mirror::None,
            ("mode", "corner") => fields.mode == Mode::Corner,
            ("mode", "load") => fields.mode == Mode::Load,
            _ => fields.mode == Mode::Data,
        };
        assert!(got, "{key}={value}");
    }
}

#[test]
fn structure_name_parsing_matches_vanilla() {
    // `setStructureName(String)`: empty is no name, a bare path gains the default
    // namespace, an unparsable name is no name.
    for (given, want) in [
        ("", ""),
        ("example", "minecraft:example"),
        ("ns:path/x", "ns:path/x"),
        ("EXAMPLE", ""),
        ("a:b:c", ""),
        ("ns:", ""),
        ("has space", ""),
    ] {
        let mut fields = Fields::fresh(Mode::Load);
        fields.set_structure_name(given);
        assert_eq!(fields.name, want, "{given}");
        assert_eq!(fields.has_structure_name(), !want.is_empty(), "{given}");
        // And through a save/load round trip.
        let nbt = Compound::new().with("name", given);
        assert_eq!(Fields::decode(&nbt).name, want, "{given}");
    }
}

/// A freshly placed structure block carries the full vanilla field set, with the mode
/// of its block state.
#[test]
fn placed_block_entity_has_fresh_fields() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    assert!(world.set_block_default(pos, state("save"), UpdateFlags::ALL));
    let entity = world.block_entity(pos).expect("a block entity");
    let fields = Fields::decode(&entity.nbt);
    assert_eq!(fields, Fields::fresh(Mode::Save));
    assert_eq!(entity.nbt.int("posY"), Some(1));
    assert_eq!(entity.nbt.string("mode"), Some("SAVE"));
    assert_eq!(entity.nbt.get("showboundingbox"), Some(&Tag::Byte(1)));
    assert_eq!(entity.nbt.get("ignoreEntities"), Some(&Tag::Byte(1)));

    // The default state is LOAD.
    let pos2 = p(1, 64, 0);
    let load = plank_data::blocks::default_state("minecraft:structure_block").unwrap();
    assert!(world.set_block_default(pos2, load, UpdateFlags::ALL));
    let entity = world.block_entity(pos2).expect("a block entity");
    assert_eq!(Fields::decode(&entity.nbt), Fields::fresh(Mode::Load));
}

/// `renderMode`: only SAVE and LOAD draw; a SAVE block showing air draws the invisible
/// blocks; a LOAD block hiding the bounding box draws nothing (a SAVE block draws its
/// box either way).
#[test]
fn render_modes() {
    let mut fields = Fields::fresh(Mode::Save);
    assert_eq!(render_mode(&fields), RenderMode::Box);
    fields.show_air = true;
    assert_eq!(render_mode(&fields), RenderMode::BoxAndInvisibleBlocks);
    fields.show_bounding_box = false;
    assert_eq!(
        render_mode(&fields),
        RenderMode::BoxAndInvisibleBlocks,
        "a save block draws even with the box hidden"
    );

    let mut fields = Fields::fresh(Mode::Load);
    assert_eq!(render_mode(&fields), RenderMode::Box);
    fields.show_air = true;
    assert_eq!(
        render_mode(&fields),
        RenderMode::Box,
        "show-air is a save-mode drawing"
    );
    fields.show_bounding_box = false;
    assert_eq!(render_mode(&fields), RenderMode::None);

    for mode in [Mode::Corner, Mode::Data] {
        assert_eq!(
            render_mode(&Fields::fresh(mode)),
            RenderMode::None,
            "{mode:?}"
        );
    }
}

fn place_named(world: &mut MemoryWorld, pos: BlockPos, mode: &str, name: &str) {
    assert!(world.set_block_default(pos, state(mode), UpdateFlags::ALL));
    let entity = world.block_entity_mut(pos).unwrap();
    entity.nbt.insert("name", Tag::String(name.to_owned()));
    entity.nbt.insert("mode", Tag::String(mode.to_uppercase()));
    entity.nbt.insert("posX", Tag::Int(0));
    entity.nbt.insert("posY", Tag::Int(1));
    entity.nbt.insert("posZ", Tag::Int(0));
}

/// `detectSize` with a single corner: the block itself joins the enclosure.
#[test]
fn detect_size_single_corner() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_named(&mut world, pos, "save", "test:x");
    place_named(&mut world, p(3, 66, 3), "corner", "test:x");
    assert!(detect_size(&mut world, pos));
    let fields = fields(&world, pos).unwrap();
    assert_eq!(fields.pos, (1, 1, 1));
    assert_eq!(fields.size, (2, 1, 2));
}

/// A detected size past the edit limit (48) is kept whole by live actions: the limit
/// clamp belongs to the saved-input load (and the edit packet), not to live reads, so a
/// build wider than the limit saves at its measured size until the chunk reloads.
#[test]
fn detect_size_keeps_sizes_past_the_edit_limit() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_named(&mut world, pos, "save", "test:wide");
    place_named(&mut world, p(61, 66, 61), "corner", "test:wide");
    assert!(detect_size(&mut world, pos));
    let fields = fields(&world, pos).unwrap();
    assert_eq!(fields.pos, (1, 1, 1));
    assert_eq!(
        fields.size,
        (60, 1, 60),
        "the measured size, not clamped to 48"
    );
    // The load clamp itself is unchanged.
    let nbt = Compound::new().with("sizeX", 60).with("posX", 60);
    assert_eq!(Fields::decode(&nbt).size.0, 48);
    assert_eq!(Fields::decode(&nbt).pos.0, 48);
}

/// `detectSize` fails for a thin enclosure, for corners outside the scan range, in the
/// wrong mode, and with no corners at all.
#[test]
fn detect_size_failures() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_named(&mut world, pos, "save", "test:x");
    // Two corners one apart on x: a delta of 1 detects nothing.
    place_named(&mut world, p(1, 64, 0), "corner", "test:x");
    place_named(&mut world, p(2, 66, 3), "corner", "test:x");
    assert!(!detect_size(&mut world, pos), "a one-wide enclosure");

    // Only LOAD detects nothing (the mode gate comes first).
    let load_pos = p(10, 64, 10);
    place_named(&mut world, load_pos, "load", "test:x");
    assert!(!detect_size(&mut world, load_pos), "load mode");

    // A corner past the ±80 scan range is invisible.
    let far_pos = p(20, 64, 20);
    place_named(&mut world, far_pos, "save", "test:far");
    place_named(&mut world, p(101, 64, 20), "corner", "test:far");
    assert!(!detect_size(&mut world, far_pos), "outside the scan range");

    // And without any corner.
    let lone = p(-10, 64, -10);
    place_named(&mut world, lone, "save", "test:lone");
    assert!(!detect_size(&mut world, lone), "no corners");
}

fn queued_triggers(world: &mut MemoryWorld) -> Vec<BlockPos> {
    world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter_map(|event| match event {
            EntityEvent::StructureBlockTrigger { pos } => Some(pos),
            _ => None,
        })
        .collect()
}

/// The redstone trigger: a rising edge powers the block and queues one trigger; holding
/// power queues none; the falling edge unpowers without one.
#[test]
fn neighbor_changed_triggers_on_the_rising_edge() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_named(&mut world, pos, "save", "test:x");
    queued_triggers(&mut world);

    let power = p(0, 65, 0);
    assert!(world.set_block_default(
        power,
        plank_data::blocks::default_state("minecraft:redstone_block").unwrap(),
        UpdateFlags::ALL
    ));
    assert!(fields(&world, pos).unwrap().powered, "powered on the rise");
    assert_eq!(queued_triggers(&mut world), [pos], "one trigger queued");

    // Neighbor churn while powered queues nothing more.
    assert!(world.set_block_default(
        p(1, 64, 0),
        plank_data::blocks::default_state("minecraft:stone").unwrap(),
        UpdateFlags::ALL
    ));
    assert!(queued_triggers(&mut world).is_empty());

    // The fall unpowers without a trigger; the next rise triggers again.
    assert!(world.set_block_default(
        power,
        plank_data::blocks::default_state("minecraft:air").unwrap(),
        UpdateFlags::ALL
    ));
    assert!(!fields(&world, pos).unwrap().powered);
    assert!(queued_triggers(&mut world).is_empty());
    assert!(world.set_block_default(
        power,
        plank_data::blocks::default_state("minecraft:redstone_block").unwrap(),
        UpdateFlags::ALL
    ));
    assert_eq!(queued_triggers(&mut world), [pos]);
}

/// `setPlacedBy`: the lent placer name becomes the author; without one it stays.
#[test]
fn placed_by_takes_the_placer_name() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_named(&mut world, pos, "save", "test:x");
    set_placed_by(&mut world, pos);
    assert_eq!(fields(&world, pos).unwrap().author, "");

    world.context().placer_name = Some("Alex".to_owned());
    set_placed_by(&mut world, pos);
    assert_eq!(fields(&world, pos).unwrap().author, "Alex");
}

/// `setMode` also rewrites the block state's mode; loading a mode rewrites it too.
#[test]
fn set_mode_syncs_the_block_state() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    assert!(world.set_block_default(pos, state("load"), UpdateFlags::ALL));
    set_mode(&mut world, pos, Mode::Corner);
    assert_eq!(mode_of(world.state(pos)), Mode::Corner);
    assert_eq!(fields(&world, pos).unwrap().mode, Mode::Corner);

    // Writing a mode through the fields and applying them syncs the state.
    with_fields(&mut world, pos, |this| {
        this.mode = Mode::Data;
    });
    assert_eq!(mode_of(world.state(pos)), Mode::Data);
}
