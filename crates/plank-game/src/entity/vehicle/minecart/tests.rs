#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::float_cmp,
    reason = "test data"
)]
//! MC's focused tests (M11d): the rail geometry tables, the classic movement and the
//! `minecart.digest` replay.
//!
//! The replay rebuilds the OR fixture track (`dm_track`) in a [`MemoryWorld`], spawns the
//! cart(s) of each case, seeds the level random and steps 200 ticks, formatting the golden's
//! `H`/`M`/`R` lines and hashing them exactly like the oracle writer (the first eight bytes of
//! SHA-256 of the case text, one LF between lines, no trailing LF). The raw capture lives
//! off-repo; only the digest entries are committed.
//!
//! The two rider cases replay the oracle's rider as a stored passenger of the zombie type
//! that does not itself simulate anything: the oracle's zombie is only a passenger-list
//! entry, never added to the level, so the cart's weight factor and activator ejection are
//! what the case observes.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use plank_types::{BlockPos, Vec3};
use sha2::{Digest, Sha256};

use super::{on_rails, spawn};
use crate::entity::EntityKind;
use crate::entity::vehicle::rail;
use crate::entity::vehicle::record::MinecartKind;
use crate::loot::random::RandomSource;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

/// The fixture origin of the oracle world (`MobSupport.OX/OY/OZ`).
const OX: i32 = 64;
/// The fixture origin's y.
const OY: i32 = 64;
/// The fixture origin's z.
const OZ: i32 = 64;

/// The level random seed of every case (`lseed`).
const LSEED: i64 = 12_648_430;

/// The committed digest, parsed: key -> 16 hex digits.
fn digest() -> BTreeMap<String, String> {
    let text = include_str!("../../ai/testdata/minecart.digest");
    let mut entries = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if let Some((key, hash)) = line.rsplit_once(' ') {
            entries.insert(key.to_owned(), hash.to_owned());
        }
    }
    entries
}

/// A rail state by block name and properties (`rail[shape=north_south]`).
fn rail_state(block: &str, properties: &[(&str, &str)]) -> u16 {
    plank_data::blocks::block(&format!("minecraft:{block}"))
        .and_then(|block| block.state_with(properties))
        .unwrap_or_else(|| panic!("no state {block}[{properties:?}]"))
}

/// Writes one fixture rail op (`set x y z block[props]`).
fn rail(
    world: &mut MemoryWorld,
    x: i32,
    y: i32,
    z: i32,
    block: &str,
    shape: &str,
    powered: Option<bool>,
) {
    let mut properties: Vec<(&str, &str)> = vec![("shape", shape)];
    if let Some(powered) = powered {
        properties.push(("powered", if powered { "true" } else { "false" }));
    }
    world.put(
        BlockPos::new(OX + x, OY + y, OZ + z),
        rail_state(block, &properties),
    );
}

/// The `dm_track` fixture: a stone floor one below the origin and the six lanes of the
/// generator.
fn build_track(world: &mut MemoryWorld) {
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
    for x in 0..40 {
        for z in 0..32 {
            world.put(BlockPos::new(OX + x, OY - 1, OZ + z), stone);
        }
    }
    let plain =
        |world: &mut MemoryWorld, x: i32, z: i32| rail(world, x, 0, z, "rail", "east_west", None);
    // Lane A (z = 2): straight, booster, detector, unpowered brake.
    for x in 2..11 {
        plain(world, x, 2);
    }
    for x in 11..16 {
        rail(world, x, 0, 2, "powered_rail", "east_west", Some(true));
    }
    for x in 16..18 {
        plain(world, x, 2);
    }
    for x in 18..21 {
        rail(world, x, 0, 2, "detector_rail", "east_west", None);
    }
    for x in 21..24 {
        plain(world, x, 2);
    }
    for x in 24..28 {
        rail(world, x, 0, 2, "powered_rail", "east_west", Some(false));
    }
    for x in 28..37 {
        plain(world, x, 2);
    }
    // Lane B (z = 8): slope up, elevated flat with a booster, slope down.
    for x in 2..9 {
        plain(world, x, 8);
    }
    rail(world, 9, 0, 8, "rail", "ascending_east", None);
    for x in 10..19 {
        let boosted = (12..=15).contains(&x);
        if boosted {
            rail(world, x, 1, 8, "powered_rail", "east_west", Some(true));
        } else {
            rail(world, x, 1, 8, "rail", "east_west", None);
        }
    }
    rail(world, 19, 0, 8, "rail", "ascending_west", None);
    for x in 20..31 {
        plain(world, x, 8);
    }
    // Lane C (z = 14 then z = 19): the east-west to north-south curve.
    for x in 2..11 {
        plain(world, x, 14);
    }
    rail(world, 11, 0, 14, "rail", "south_west", None);
    for z in 15..19 {
        let boosted = (16..=18).contains(&z);
        if boosted {
            rail(world, 11, 0, z, "powered_rail", "north_south", Some(true));
        } else {
            rail(world, 11, 0, z, "rail", "north_south", None);
        }
    }
    rail(world, 11, 0, 19, "rail", "north_west", None);
    for x in 2..11 {
        plain(world, x, 19);
    }
    // Lane D (z = 22): the powered activator rail.
    for x in 2..9 {
        plain(world, x, 22);
    }
    for x in 9..13 {
        rail(world, x, 0, 22, "activator_rail", "east_west", Some(true));
    }
    for x in 13..21 {
        plain(world, x, 22);
    }
    // Lane E (z = 26): the bump lane.
    for x in 2..21 {
        plain(world, x, 26);
    }
    // Lane F (z = 30): the track that ends.
    for x in 2..9 {
        plain(world, x, 30);
    }
}

/// The second cart of a case: `(x, z, motion x, motion z)` and its raw fixture text.
type OtherCart = ((i32, i32, f64, f64), &'static str);

/// One `case minecart` line of the fixture.
struct Case {
    /// The case label.
    label: &'static str,
    /// The case's index in the fixture (its order among the minecart cases).
    index: u32,
    /// `x,y,z` in fixture coordinates.
    start: (i32, i32, i32),
    /// The initial motion (`mot=x,z`).
    motion: (f64, f64),
    /// The second cart (`other=x,z,motx,motz`) and its raw text.
    other: Option<OtherCart>,
    /// A zombie rider. The oracle's rider is only a passenger-list entry (never added to
    /// the level); the replay represents it as a stored entity of the zombie type that does
    /// not simulate anything itself, so the cart's weight and activator ejection are the
    /// same as the golden's.
    rider: bool,
}

/// The replayed cases, in the fixture's order (the two rider cases are not replayed).
const CASES: [Case; 8] = [
    Case {
        label: "straight",
        index: 0,
        start: (6, 0, 2),
        motion: (0.3, 0.0),
        other: None,
        rider: false,
    },
    Case {
        label: "slope",
        index: 1,
        start: (5, 0, 8),
        motion: (0.4, 0.0),
        other: None,
        rider: false,
    },
    Case {
        label: "curve",
        index: 2,
        start: (3, 0, 14),
        motion: (0.4, 0.0),
        other: None,
        rider: false,
    },
    Case {
        label: "activator",
        index: 3,
        start: (3, 0, 22),
        motion: (0.3, 0.0),
        other: None,
        rider: false,
    },
    Case {
        label: "bump",
        index: 4,
        start: (3, 0, 26),
        motion: (0.35, 0.0),
        other: Some(((10, 26, 0.0, 0.0), "10,26,0,0")),
        rider: false,
    },
    Case {
        label: "derail",
        index: 5,
        start: (3, 0, 30),
        motion: (0.3, 0.0),
        other: None,
        rider: false,
    },
    Case {
        label: "rider_zombie_weight",
        index: 6,
        start: (6, 0, 2),
        motion: (0.2, 0.0),
        other: None,
        rider: true,
    },
    Case {
        label: "rider_zombie_activator",
        index: 7,
        start: (3, 0, 22),
        motion: (0.3, 0.0),
        other: None,
        rider: true,
    },
];

/// `Long.toHexString(Double.doubleToRawLongBits(v))`.
fn hx64(v: f64) -> String {
    format!("{:x}", v.to_bits())
}

/// `Integer.toHexString(Float.floatToRawIntBits(v))`.
fn hx32(v: f32) -> String {
    format!("{:x}", v.to_bits())
}

/// The oracle's `stateName`: registry name, then the sorted `property=value` values.
fn state_name(state: u16) -> String {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return "minecraft:air".to_owned();
    };
    let mut properties: Vec<String> = block
        .property_values(state)
        .unwrap_or_default()
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    properties.sort();
    if properties.is_empty() {
        block.name.to_owned()
    } else {
        format!("{}[{}]", block.name, properties.join(","))
    }
}

/// The `H` line of `case`.
fn head_line(case: &Case) -> String {
    let (x, y, z) = case.start;
    let (mx, mz) = case.motion;
    let other = case
        .other
        .map_or_else(String::new, |(_, text)| format!(" other={text}"));
    let rider = if case.rider {
        "rider=zombie riding=true"
    } else {
        "rider=none"
    };
    format!(
        "H dm_track {} {} start={x},{y},{z} mot={},{} ticks=200 seed=0 lseed={LSEED} {rider}{other} exp=false behavior=OldMinecartBehavior",
        case.label,
        case.index,
        hx64(mx),
        hx64(mz),
    )
}

/// The `M` line of tick `t`.
fn tick_line(world: &MemoryWorld, case: &Case, cart: i32, other: Option<i32>, t: u32) -> String {
    let entity = world
        .context_ref()
        .entities
        .get(cart)
        .expect("the cart is in the store");
    let base = &entity.base;
    let (hurt_time, damage) = match &entity.kind {
        EntityKind::Vehicle(vehicle) => (vehicle.hurt_time, vehicle.damage),
        _ => panic!("a vehicle"),
    };
    let rail_pos = super::rail::current_block_pos_or_rail_below(world, base.pos);
    let pax = base.passenger_ids.first().map_or_else(
        || format!("pax={}", base.passenger_ids.len()),
        |first| {
            format!(
                "pax={} paxType={}",
                base.passenger_ids.len(),
                type_path(world, *first)
            )
        },
    );
    let mut line = format!(
        "M dm_track {} {} {t} pos={},{},{} mot={},{},{} yaw={} gnd={} rails={} rail={},{},{}:{} {pax} hurt={}/{} fd={}",
        case.label,
        case.index,
        hx64(base.pos.x),
        hx64(base.pos.y),
        hx64(base.pos.z),
        hx64(base.motion.x),
        hx64(base.motion.y),
        hx64(base.motion.z),
        hx32(base.yaw),
        u8::from(base.on_ground),
        u8::from(on_rails(world, cart)),
        rail_pos.x - OX,
        rail_pos.y - OY,
        rail_pos.z - OZ,
        state_name(world.state(rail_pos)),
        hurt_time,
        hx32(damage),
        hx64(base.fall_distance),
    );
    if let Some(other) = other {
        let entity = world
            .context_ref()
            .entities
            .get(other)
            .expect("the second cart is in the store");
        let base = &entity.base;
        let _ = write!(
            line,
            " other={},{},{}|{},{},{}",
            hx64(base.pos.x),
            hx64(base.pos.y),
            hx64(base.pos.z),
            hx64(base.motion.x),
            hx64(base.motion.y),
            hx64(base.motion.z),
        );
    }
    line
}

/// The registry path of the entity type `id` (`BuiltInRegistries.ENTITY_TYPE.getKey(...)
/// .getPath()`), `unknown` for an id with no type.
fn type_path(world: &MemoryWorld, id: i32) -> &'static str {
    world
        .context_ref()
        .entities
        .get(id)
        .and_then(|e| u16::try_from(e.base.type_id).ok())
        .and_then(plank_data::entities::entity_type)
        .map_or("unknown", |entity_type| {
            entity_type
                .name
                .strip_prefix("minecraft:")
                .unwrap_or(entity_type.name)
        })
}

/// The `R` line: the next long of the cart random (seeded 0; the minecart code draws no
/// random) and of the level random after the trace.
fn tail_line(world: &mut MemoryWorld, case: &Case) -> String {
    let mut cart_random = crate::loot::random::LegacyRandom::new(0);
    format!(
        "R dm_track {} {} mr={:x} lr={:x}",
        case.label,
        case.index,
        cart_random.next_long(),
        world.context().random.next_long(),
    )
}

/// Runs one case and returns its lines (`H`, the 201 `M` lines, `R`).
fn trace(case: &Case) -> Vec<String> {
    let mut world = MemoryWorld::new();
    // The oracle freezes random ticks (`RANDOM_TICK_SPEED` 0).
    world.context().rules.random_tick_speed = 0;
    build_track(&mut world);
    let (x, y, z) = case.start;
    let pos = Vec3::new(
        f64::from(OX + x) + 0.5,
        f64::from(OY + y),
        f64::from(OZ + z) + 0.5,
    );
    let cart = spawn(
        &mut world,
        MinecartKind::Rideable,
        pos,
        Vec3::new(case.motion.0, 0.0, case.motion.1),
    )
    .expect("a minecart");
    let other = case.other.map(|((x, z, mx, mz), _)| {
        let pos = Vec3::new(
            f64::from(OX + x) + 0.5,
            f64::from(OY + y),
            f64::from(OZ + z) + 0.5,
        );
        spawn(
            &mut world,
            MinecartKind::Rideable,
            pos,
            Vec3::new(mx, 0.0, mz),
        )
        .expect("a second minecart")
    });
    if case.rider {
        let zombie = plank_data::entities::entity_type_named("minecraft:zombie").expect("zombie");
        let zombie_id =
            plank_data::entities::entity_type_id("minecraft:zombie").expect("zombie type");
        let rider = world.context().entity_ids.next();
        let base = crate::entity::EntityBase::new(
            rider,
            u128::from(rider.cast_unsigned()),
            i32::from(zombie_id),
            pos,
            zombie.width,
            zombie.height,
        );
        world.context().entities.add(crate::entity::Entity {
            base,
            kind: EntityKind::Static(crate::entity::static_entity::StaticEntity {
                raw: plank_nbt::Compound::new(),
            }),
        });
        assert!(
            crate::entity::mount::mount(&mut world, rider, cart),
            "the rider mounts"
        );
    }
    world.context().random = crate::loot::random::LegacyRandom::new(LSEED);
    let mut lines = vec![head_line(case)];
    for t in 0..=200 {
        if t > 0 {
            world.step(1);
        }
        lines.push(tick_line(&world, case, cart, other, t));
    }
    lines.push(tail_line(&mut world, case));
    lines
}

/// The oracle writer's hash: the first eight bytes of SHA-256 of the case text.
fn hash(lines: &[String]) -> String {
    let text = lines.join("\n");
    let digest = Sha256::digest(text.as_bytes());
    digest[..8].iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The exit table of every rail shape (`AbstractMinecart.EXITS`).
#[test]
fn rail_exits_follow_the_vanilla_table() {
    use crate::rail::state::RailShape;
    assert_eq!(rail::exits(RailShape::NorthSouth), ((0, 0, -1), (0, 0, 1)));
    assert_eq!(rail::exits(RailShape::EastWest), ((-1, 0, 0), (1, 0, 0)));
    assert_eq!(
        rail::exits(RailShape::AscendingEast),
        ((-1, -1, 0), (1, 0, 0))
    );
    assert_eq!(
        rail::exits(RailShape::AscendingWest),
        ((-1, 0, 0), (1, -1, 0))
    );
    assert_eq!(
        rail::exits(RailShape::AscendingNorth),
        ((0, 0, -1), (0, -1, 1))
    );
    assert_eq!(
        rail::exits(RailShape::AscendingSouth),
        ((0, -1, -1), (0, 0, 1))
    );
    assert_eq!(rail::exits(RailShape::SouthEast), ((0, 0, 1), (1, 0, 0)));
    assert_eq!(rail::exits(RailShape::SouthWest), ((0, 0, 1), (-1, 0, 0)));
    assert_eq!(rail::exits(RailShape::NorthWest), ((0, 0, -1), (-1, 0, 0)));
    assert_eq!(rail::exits(RailShape::NorthEast), ((0, 0, -1), (1, 0, 0)));
}

/// A cart snaps onto the line between its rail's exits (a flat rail keeps x/z, y is the rail
/// top), the rail cell is found one block below when needed, and off a rail there is no snap.
#[test]
fn the_cart_snaps_onto_the_rail_line() {
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 64, 0),
        rail_state("rail", &[("shape", "east_west")]),
    );
    assert_eq!(
        rail::get_pos(&world, Vec3::new(0.5, 64.5, 0.5)),
        Some(Vec3::new(0.5, 64.0625, 0.5))
    );
    assert_eq!(
        rail::current_block_pos_or_rail_below(&world, Vec3::new(0.5, 65.0, 0.5)),
        BlockPos::new(0, 64, 0)
    );
    assert_eq!(rail::get_pos(&world, Vec3::new(20.5, 64.5, 20.5)), None);
}

/// Water lowers the speed cap to 0.2 and adds its 0.95 factor on top of the natural
/// slowdown (0.96 empty); the y motion is zeroed either way.
#[test]
fn water_slows_and_lowers_the_speed_cap() {
    let mut world = MemoryWorld::new();
    let pos = Vec3::new(
        f64::from(OX + 6) + 0.5,
        f64::from(OY),
        f64::from(OZ + 2) + 0.5,
    );
    let cart = spawn(&mut world, MinecartKind::Rideable, pos, Vec3::ZERO).expect("a cart");
    assert!(!super::in_water(&world, cart));
    assert_eq!(super::max_speed(&world, cart), 0.4);
    let water = plank_data::blocks::default_state("minecraft:water").expect("water");
    world.put(BlockPos::new(OX + 6, OY, OZ + 2), water);
    assert!(super::in_water(&world, cart));
    assert_eq!(super::max_speed(&world, cart), 0.2);
    let slowed = super::apply_natural_slowdown(&mut world, cart, Vec3::new(1.0, 0.5, 1.0));
    assert_eq!(slowed.x, 0.96 * f64::from(0.95_f32));
    assert_eq!(slowed.y, 0.0);
}

/// The offset lookup moves along the track's horizontal axis before snapping: at offset 0 it
/// is the plain snap, and a quarter block along a flat east-west rail moves x by 0.25.
#[test]
fn the_offset_lookup_moves_along_the_track() {
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 64, 0),
        rail_state("rail", &[("shape", "east_west")]),
    );
    let pos = Vec3::new(0.5, 64.5, 0.5);
    assert_eq!(
        rail::get_pos_offs(&world, pos, 0.0),
        rail::get_pos(&world, pos)
    );
    assert_eq!(
        rail::get_pos_offs(&world, pos, 0.25),
        Some(Vec3::new(0.75, 64.0625, 0.5))
    );
}

/// A slope snaps onto the line between its exits with the doubled rise: rising adds half
/// a block after the interpolation, falling adds a full block.
#[test]
fn the_cart_snaps_onto_a_slope() {
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 64, 0),
        rail_state("rail", &[("shape", "ascending_east")]),
    );
    assert_eq!(
        rail::get_pos(&world, Vec3::new(0.75, 64.5, 0.5)),
        Some(Vec3::new(0.75, 64.8125, 0.5))
    );
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 64, 0),
        rail_state("rail", &[("shape", "ascending_west")]),
    );
    assert_eq!(
        rail::get_pos(&world, Vec3::new(0.5, 64.5, 0.5)),
        Some(Vec3::new(0.5, 64.5625, 0.5))
    );
}

/// On a diagonal rail (both direction differences nonzero) the progress is the doubled
/// projection of the offset from the first exit centre.
#[test]
fn the_cart_snaps_onto_a_diagonal() {
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 64, 0),
        rail_state("rail", &[("shape", "south_east")]),
    );
    assert_eq!(
        rail::get_pos(&world, Vec3::new(0.75, 64.5, 0.75)),
        Some(Vec3::new(0.75, 64.0625, 0.75))
    );
}

/// The offset lookup on a slope starts one block higher and then snaps; moving onto the
/// lower exit's cell lowers the lookup height by that exit's drop before the final lookup.
#[test]
fn the_offset_lookup_on_a_slope() {
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 64, 0),
        rail_state("rail", &[("shape", "ascending_east")]),
    );
    assert_eq!(
        rail::get_pos_offs(&world, Vec3::new(0.5, 64.5, 0.5), 0.25),
        Some(Vec3::new(0.75, 64.8125, 0.5))
    );
    // Onto the lower (second) exit cell of an ascending-west rail: the height drops by one
    // and there is no rail at the lowered cell, so there is no position.
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 64, 0),
        rail_state("rail", &[("shape", "ascending_west")]),
    );
    assert_eq!(
        rail::get_pos_offs(&world, Vec3::new(0.5, 64.5, 0.5), 0.75),
        None
    );
}

/// A minecart item clicked on a rail spawns its cart at the rail's centre (half a block
/// higher on a slope) and is used; on anything else the use fails.
#[test]
#[allow(clippy::too_many_lines, reason = "one dispatch, three placements")]
fn placing_a_minecart_item_on_a_rail_spawns_it() {
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hand, Hit, Placer};
    use crate::interaction::use_on::{ContainerUse, InteractionResult, UseContext, use_item_on};

    let mut world = MemoryWorld::new();
    let rail_pos = BlockPos::new(8, 64, 8);
    let click = |world: &mut MemoryWorld, stack: &mut plank_items::ItemStack, pos: BlockPos| {
        let placer = Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: plank_types::GameMode::Survival,
            yaw: 0.0,
            pitch: 60.0,
            eyes: Vec3::new(8.5, 65.62, 6.5),
            feet: Vec3::new(8.5, 64.0, 6.5),
            secondary_use: false,
            op_level: 0,
        };
        let mut signs = SignEditors::new();
        let mut random = crate::loot::random::LegacyRandom::new(0);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &placer,
            signs: &mut signs,
            random: &mut random,
            containers,
            hotbar: None,
        };
        let hit = Hit {
            pos,
            face: crate::world::Direction::Up,
            location: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        };
        use_item_on(
            world,
            &mut context,
            Hand::Main,
            stack,
            &plank_items::ItemStack::EMPTY,
            hit,
        )
        .result
    };
    let mut stack = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:minecart").expect("minecart item"),
        2,
    );
    let custom = plank_items::components::text::Text::literal("Named cart");
    stack.set(
        plank_items::ComponentType::CUSTOM_NAME,
        plank_items::components::ComponentValue::Text(std::sync::Arc::new(custom.clone())),
    );
    world.put(rail_pos, rail_state("rail", &[("shape", "east_west")]));
    let result = click(&mut world, &mut stack, rail_pos);
    assert!(matches!(
        result,
        InteractionResult::Success(crate::interaction::use_on::SwingSource::Client)
    ));
    assert_eq!(stack.count(), 1);
    let cart = world
        .context_ref()
        .entities
        .iter()
        .find(|e| matches!(e.kind, EntityKind::Vehicle(_)))
        .expect("a minecart");
    assert_eq!(cart.base.pos, Vec3::new(8.5, 64.0625, 8.5));
    // The item's custom name goes to the cart (`createDefaultStackConfig`).
    assert_eq!(
        cart.base.custom_name,
        Some(plank_items::components::text::text_to_nbt(&custom).unwrap())
    );
    // A slope adds half a block; a non-rail fails and spawns nothing.
    let slope = BlockPos::new(9, 64, 8);
    world.put(slope, rail_state("rail", &[("shape", "ascending_east")]));
    let result = click(&mut world, &mut stack, slope);
    assert!(matches!(
        result,
        InteractionResult::Success(crate::interaction::use_on::SwingSource::Client)
    ));
    assert_eq!(stack.count(), 0);
    let above = world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Vehicle(_)))
        .map(|e| e.base.pos)
        .find(|pos| pos.x == 9.5)
        .expect("the second cart");
    assert_eq!(above, Vec3::new(9.5, 64.5625, 8.5));
    let mut stack = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:minecart").expect("minecart item"),
        1,
    );
    let result = click(&mut world, &mut stack, BlockPos::new(8, 64, 6));
    assert_eq!(result, InteractionResult::Fail);
    assert_eq!(stack.count(), 1);
}

/// Every replayed case matches its committed digest entry.
#[test]
fn m11d_mc_minecart_digest_replay() {
    let entries = digest();
    assert_eq!(entries.len(), 8);
    for case in &CASES {
        let lines = trace(case);
        let got = hash(&lines);
        let key = format!("dm_track:{}", case.label);
        let want = entries.get(&key).unwrap_or_else(|| panic!("{key} missing"));
        assert_eq!(&got, want, "{key} (first tick line: {})", lines[1]);
    }
}

/// The numbers of a `[1.0d, 2.0d, 3.0d]` list.
fn list_numbers(text: &str) -> Vec<f64> {
    text.trim_matches(['[', ']'])
        .split(',')
        .map(|n| n.trim().trim_end_matches('d').parse().expect("a number"))
        .collect()
}

/// Three carts on the rail loop of the `rails` world lab (a rideable cart, a rideable cart with
/// a pig and a hopper cart, all running the same way) match a per-tick trace of a Paper server
/// (the position and the motion of each cart after every tick, ticks 0..400): the carts push
/// each other along the straights and the curves.
#[test]
fn loop_trace_matches_the_reference() {
    let mut world = MemoryWorld::new();
    world.context().rules.random_tick_speed = 0;
    let rails = |world: &mut MemoryWorld, x: i32, z: i32, block: &str, props: &[(&str, &str)]| {
        world.put(BlockPos::new(x, -60, z), rail_state(block, props));
    };
    let block = plank_data::blocks::default_state("minecraft:redstone_block").expect("block");
    for x in (-8..=8).step_by(4) {
        world.put(BlockPos::new(x, -61, -5), block);
        world.put(BlockPos::new(x, -61, 5), block);
    }
    world.put(BlockPos::new(-10, -61, 0), block);
    world.put(BlockPos::new(10, -61, 0), block);
    for x in -9..=9 {
        for z in [-5, 5] {
            rails(&mut world, x, z, "rail", &[("shape", "east_west")]);
        }
    }
    for z in -4..=4 {
        for x in [-10, 10] {
            rails(&mut world, x, z, "rail", &[("shape", "north_south")]);
        }
    }
    rails(&mut world, -10, -5, "rail", &[("shape", "south_east")]);
    rails(&mut world, 10, -5, "rail", &[("shape", "south_west")]);
    rails(&mut world, 10, 5, "rail", &[("shape", "north_west")]);
    rails(&mut world, -10, 5, "rail", &[("shape", "north_east")]);
    let powered = |shape| [("shape", shape), ("powered", "true")];
    for x in (-8..=8).step_by(4) {
        for z in [-5, 5] {
            rails(&mut world, x, z, "powered_rail", &powered("east_west"));
        }
    }
    rails(&mut world, -10, 0, "powered_rail", &powered("north_south"));
    rails(&mut world, 10, 0, "powered_rail", &powered("north_south"));
    rails(
        &mut world,
        5,
        -5,
        "detector_rail",
        &[("shape", "east_west")],
    );
    let ca = spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(4.5, -60.0, -4.5),
        Vec3::new(0.5, 0.0, 0.0),
    )
    .expect("a cart");
    let cb = spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(-3.5, -60.0, 5.5),
        Vec3::new(-0.5, 0.0, 0.0),
    )
    .expect("a cart");
    let pig = world.add_mob("minecraft:pig", Vec3::new(-3.5, -60.0, 5.5));
    assert!(crate::entity::mount::mount(&mut world, pig, cb));
    let ch = spawn(
        &mut world,
        MinecartKind::Hopper,
        Vec3::new(-7.5, -60.0, -4.5),
        Vec3::new(0.5, 0.0, 0.0),
    )
    .expect("a cart");
    let carts = [("ca", ca), ("cb", cb), ("ch", ch)];
    let reference = include_str!("testdata/paper_loop.txt");
    let mut lines = reference.lines();
    let mut problems = Vec::new();
    for tick in 0..400 {
        world.step(1);
        for (label, id) in carts {
            let line = lines.next().expect("a reference line");
            let parts: Vec<&str> = line.split(" pos ").collect();
            let (pos, motion) = parts[1].split_once(" motion ").expect("a motion");
            assert!(parts[0].starts_with(&format!("t{tick} {label}")), "{line}");
            let want = (list_numbers(pos), list_numbers(motion));
            let base = &world.context_ref().entities.get(id).expect("a cart").base;
            let got = (
                vec![base.pos.x, base.pos.y, base.pos.z],
                vec![base.motion.x, base.motion.y, base.motion.z],
            );
            if want != got {
                problems.push(format!("t{tick} {label}: want {want:?} got {got:?}"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} differences; first: {:#?}",
        problems.len(),
        &problems[..problems.len().min(8)]
    );
}

/// A cart-cart push marks the new motion for the tracker on both carts (`Entity.push`'s
/// `needsSync`): the motion packet goes out in the same tick, not at the next periodic
/// update.
#[test]
fn a_cart_push_marks_the_motion_for_the_tracker() {
    let mut world = MemoryWorld::new();
    let a = spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::new(0.2, 0.0, 0.0),
    )
    .expect("a cart");
    let b = spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(1.5, 64.0, 0.5),
        Vec3::new(-0.2, 0.0, 0.0),
    )
    .expect("a cart");
    for id in [a, b] {
        world
            .context()
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .needs_sync = false;
    }
    super::push_and_pickup_entities(&mut world, a);
    let marked = |world: &MemoryWorld, id: i32| {
        let base = &world.context_ref().entities.get(id).unwrap().base;
        (base.needs_sync, base.motion)
    };
    let (a_sync, a_motion) = marked(&world, a);
    let (b_sync, b_motion) = marked(&world, b);
    assert!(a_sync && b_sync, "both carts are marked: {a_sync} {b_sync}");
    assert!(
        a_motion.x < 0.2 && b_motion.x > -0.2,
        "both motions changed: {a_motion:?} {b_motion:?}"
    );
}

/// `OldMinecartBehavior.pushAndPickupEntities` over `getEntities(…, pushableBy(…))`: a
/// player beside a moving rideable cart is pushed (never mounted), a spectator is not.
#[test]
fn a_moving_cart_pushes_a_player() {
    let mut world = MemoryWorld::new();
    let a = spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::new(0.2, 0.0, 0.0),
    )
    .expect("a cart");
    world.add_player(crate::world::PlayerFacts::standing(
        7,
        Vec3::new(1.4, 64.0, 0.5),
    ));
    let mut spectator = crate::world::PlayerFacts::standing(8, Vec3::new(1.4, 64.0, 0.5));
    spectator.spectator = true;
    world.add_player(spectator);
    world.context().events.entities.take();
    super::push_and_pickup_entities(&mut world, a);
    let events = world.context().events.entities.take();
    let pushes: Vec<(i32, Vec3)> = events
        .iter()
        .filter_map(|e| match e {
            crate::entity::events::EntityEvent::PlayerPush { target, motion } => {
                Some((*target, *motion))
            }
            _ => None,
        })
        .collect();
    assert_eq!(pushes.len(), 1, "one push: {events:?}");
    assert_eq!(pushes[0].0, 7);
    assert!(
        pushes[0].1.x > 0.0,
        "pushed away from the cart: {:?}",
        pushes[0].1
    );
    assert_eq!(pushes[0].1.z, 0.0);
    // `player.push(cart)` moves both: the cart, which nobody rides, is slowed by it.
    let left = world.context_ref().entities.get(a).unwrap().base.motion;
    assert!((left.x - (0.2 - pushes[0].1.x)).abs() < 1e-12, "{left:?}");
}

/// The removed local `Mth.sin`/`Mth.cos` copies computed the table value inline; over every
/// index they agree with `util::mth` bit for bit.
#[test]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "the index arithmetic of the old copy"
)]
fn mth_sin_cos_match_the_shared_table() {
    const SCALE: f64 = 10_430.378_350_470_453;
    for index in 0..65_536_i64 {
        let value = index as f64 / SCALE;
        let old_index = ((value * SCALE) as i64 & 65535) as f64;
        let old_sin = f64::from((old_index / SCALE).sin() as f32);
        assert_eq!(
            f64::from(crate::util::mth::sin(value)),
            old_sin,
            "sin {index}"
        );
        let old_index = ((value * SCALE + 16_384.0) as i64 & 65535) as f64;
        let old_cos = f64::from((old_index / SCALE).sin() as f32);
        assert_eq!(
            f64::from(crate::util::mth::cos(value)),
            old_cos,
            "cos {index}"
        );
    }
}

/// 26.4 keeps the minecart's fall step: the effects call at the position adds nothing and its
/// own `updateFallDistanceAndCheckFallDamage` counts the real move, like 26.3.
#[test]
fn mv_b2_cart_off_a_rail_falls_like_26_3() {
    use plank_data::{GameVersion, game_data};

    use crate::entity::players::NoPlayers;

    let fall = |version: GameVersion| {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let id = spawn(
                &mut world,
                MinecartKind::Rideable,
                Vec3::new(0.5, 70.0, 0.5),
                Vec3::ZERO,
            )
            .expect("a cart");
            let mut players = NoPlayers;
            for _ in 0..10 {
                crate::entity::vehicle::tick::tick(&mut world, &mut players, id);
            }
            world
                .context_ref()
                .entities
                .get(id)
                .unwrap()
                .base
                .fall_distance
        })
    };
    let old = fall(GameVersion::V26_3);
    let new = fall(GameVersion::V26_4);
    assert!(old > 0.0, "the cart fell: {old}");
    assert!((old - new).abs() < 0.5, "26.3 {old}, 26.4 {new}");
}

/// Two carts for the push tests: `a` at the origin facing east (yaw 0), `b` one block
/// further east, with the given kinds and motions.
fn pinned_cart_pair(
    world: &mut MemoryWorld,
    a_kind: MinecartKind,
    a_motion: Vec3,
    b_kind: MinecartKind,
    b_motion: Vec3,
) -> (i32, i32) {
    let a = spawn(world, a_kind, Vec3::new(0.5, 64.0, 0.5), a_motion).expect("a cart");
    let b = spawn(world, b_kind, Vec3::new(1.5, 64.0, 0.5), b_motion).expect("a cart");
    (a, b)
}

fn pinned_motion(world: &MemoryWorld, id: i32) -> Vec3 {
    world.context_ref().entities.get(id).unwrap().base.motion
}

fn pinned_needs_sync(world: &MemoryWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .needs_sync
}

/// A powered activator on a rideable cart drops its riders first; only when no hurt
/// wobble is running does it then flip the wobble sign, set the wobble time and the
/// damage, and mark the cart for sync. An unpowered activator does nothing.
#[test]
fn pinned_activator_ejects_before_hurt_values() {
    let mut world = MemoryWorld::new();
    let cart = spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::ZERO,
    )
    .expect("a cart");
    let view = |world: &MemoryWorld| {
        let entity = world.context_ref().entities.get(cart).unwrap();
        let (dir, time, damage) = match &entity.kind {
            EntityKind::Vehicle(v) => (v.hurt_dir, v.hurt_time, v.damage),
            _ => panic!("a vehicle"),
        };
        (
            entity.base.passenger_ids.clone(),
            dir,
            time,
            damage,
            entity.base.sync_velocity,
            entity.base.needs_sync,
        )
    };
    let arm = |world: &mut MemoryWorld| {
        world
            .context()
            .entities
            .get_mut(cart)
            .unwrap()
            .base
            .passenger_ids
            .push(999_999);
    };
    arm(&mut world);
    // Unpowered: rider, wobble sign and sync marks all stay.
    super::activate_rideable(&mut world, cart, false);
    assert_eq!(view(&world), (vec![999_999], 1, 0, 0.0, false, false));
    // Powered: the rider leaves, then the hurt values are set in order and marked.
    super::activate_rideable(&mut world, cart, true);
    assert_eq!(view(&world), (vec![], -1, 10, 50.0, true, true));
    // Powered again while the wobble runs: the rider still leaves, the values stay.
    arm(&mut world);
    super::activate_rideable(&mut world, cart, true);
    assert_eq!(view(&world), (vec![], -1, 10, 50.0, true, true));
}

/// Cart against cart: each cart's motion is first rescaled (a furnace cart facing a
/// plain cart keeps 0.95 of it, every other cart 0.2), then the shove is added to the
/// cart that receives one. With no furnace involved both receive the midpoint shove.
#[test]
fn pinned_push_other_minecart_branches() {
    use MinecartKind::{Furnace, Rideable};

    // Neither furnace: both rescaled to 0.2, shoved from the shared midpoint motion.
    let mut world = MemoryWorld::new();
    let (a, b) = pinned_cart_pair(
        &mut world,
        Rideable,
        Vec3::new(4.0, 5.0, 6.0),
        Rideable,
        Vec3::new(10.0, 11.0, 12.0),
    );
    super::push_other_minecart(&mut world, a, b, 0.01, 0.02);
    assert_eq!(
        pinned_motion(&world, a),
        Vec3::new(4.0 * 0.2 + (7.0 - 0.01), 5.0, 6.0 * 0.2 + (9.0 - 0.02))
    );
    assert_eq!(
        pinned_motion(&world, b),
        Vec3::new(10.0 * 0.2 + (7.0 + 0.01), 11.0, 12.0 * 0.2 + (9.0 + 0.02))
    );
    assert!(pinned_needs_sync(&world, a) && pinned_needs_sync(&world, b));

    // The other cart is a furnace: it keeps 0.95 and is not shoved; this cart is shoved
    // by the furnace cart's motion.
    let mut world = MemoryWorld::new();
    let (a, b) = pinned_cart_pair(
        &mut world,
        Rideable,
        Vec3::new(4.0, 5.0, 6.0),
        Furnace,
        Vec3::new(10.0, 11.0, 12.0),
    );
    super::push_other_minecart(&mut world, a, b, 0.01, 0.02);
    assert_eq!(
        pinned_motion(&world, a),
        Vec3::new(4.0 * 0.2 + (10.0 - 0.01), 5.0, 6.0 * 0.2 + (12.0 - 0.02))
    );
    assert_eq!(
        pinned_motion(&world, b),
        Vec3::new(10.0 * 0.95, 11.0, 12.0 * 0.95)
    );
    assert!(pinned_needs_sync(&world, a) && !pinned_needs_sync(&world, b));

    // This cart is a furnace: it keeps 0.95 and is not shoved; the other cart is shoved
    // by this cart's motion on top of its own rescaled motion.
    let mut world = MemoryWorld::new();
    let (a, b) = pinned_cart_pair(
        &mut world,
        Furnace,
        Vec3::new(4.0, 5.0, 6.0),
        Rideable,
        Vec3::new(10.0, 11.0, 12.0),
    );
    super::push_other_minecart(&mut world, a, b, 0.01, 0.02);
    assert_eq!(
        pinned_motion(&world, a),
        Vec3::new(4.0 * 0.95, 5.0, 6.0 * 0.95)
    );
    assert_eq!(
        pinned_motion(&world, b),
        Vec3::new(10.0 * 0.2 + (4.0 + 0.01), 11.0, 12.0 * 0.2 + (6.0 + 0.02))
    );
    assert!(!pinned_needs_sync(&world, a) && pinned_needs_sync(&world, b));

    // Sideways (the other cart north of this one while it faces east): the alignment
    // test stops the push entirely.
    let mut world = MemoryWorld::new();
    let a = spawn(
        &mut world,
        Rideable,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::new(4.0, 5.0, 6.0),
    )
    .expect("a cart");
    let b = spawn(
        &mut world,
        Rideable,
        Vec3::new(0.5, 64.0, -0.5),
        Vec3::new(10.0, 11.0, 12.0),
    )
    .expect("a cart");
    super::push_other_minecart(&mut world, a, b, 0.01, 0.02);
    assert_eq!(pinned_motion(&world, a), Vec3::new(4.0, 5.0, 6.0));
    assert_eq!(pinned_motion(&world, b), Vec3::new(10.0, 11.0, 12.0));
}

/// The cart push's shove along the gap: each component is divided by the gap length,
/// scaled by the capped reciprocal, then by 0.1 (as a float value) and by 0.5, each
/// step a separate rounding.
#[test]
#[allow(
    clippy::manual_midpoint,
    reason = "the expected value is the code's own (a + b) / 2 form"
)]
fn pinned_minecart_push_scaling_order() {
    let mut world = MemoryWorld::new();
    let (a, b) = pinned_cart_pair(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(4.0, 5.0, 6.0),
        MinecartKind::Rideable,
        Vec3::new(10.0, 11.0, 12.0),
    );
    super::minecart_push(&mut world, a, b);
    // The gap is one block west-to-east: length 1, so the reciprocal cap does not bind.
    let mut shove = 1.0_f64;
    shove /= 1.0;
    let mut reach = 1.0_f64 / 1.0;
    if reach > 1.0 {
        reach = 1.0;
    }
    shove *= reach;
    shove *= f64::from(0.1_f32);
    shove *= 0.5;
    let shared_x = (10.0 + 4.0) / 2.0;
    let shared_z = (12.0 + 6.0) / 2.0;
    assert_eq!(
        pinned_motion(&world, a),
        Vec3::new(
            4.0 * 0.2 + (shared_x - shove),
            5.0,
            6.0 * 0.2 + (shared_z - 0.0)
        )
    );
    assert_eq!(
        pinned_motion(&world, b),
        Vec3::new(
            10.0 * 0.2 + (shared_x + shove),
            11.0,
            12.0 * 0.2 + (shared_z + 0.0)
        )
    );
}

/// Off the rails: the horizontal motion is clamped to the cart's top speed first; on
/// the ground the clamped motion is halved and the cart moves by that; airborne the
/// cart moves by the clamped motion and every component then takes the air drag.
#[test]
fn pinned_come_off_track_clamp_halve_and_drag() {
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");

    // On the ground over a stone floor.
    let mut world = MemoryWorld::new();
    for x in -1..=2 {
        for z in -1..=2 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let cart = spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::new(0.8, 0.0, -0.8),
    )
    .expect("a cart");
    world
        .context()
        .entities
        .get_mut(cart)
        .unwrap()
        .base
        .on_ground = true;
    super::come_off_track(&mut world, cart);
    let base = &world.context_ref().entities.get(cart).unwrap().base;
    assert_eq!((base.pos.x, base.pos.z), (0.5 + 0.2, 0.5 - 0.2));
    // After that step the shared move no longer reports the cart standing, so the
    // airborne drag follows once, on the halved motion.
    assert!(!base.on_ground);
    let drag = super::air_drag();
    assert_eq!((base.motion.x, base.motion.z), (0.2 * drag, -0.2 * drag));

    // Airborne with nothing below: clamped, moved, then dragged per component.
    let mut world = MemoryWorld::new();
    let cart = spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(0.5, 70.0, 0.5),
        Vec3::new(0.8, 0.0, -0.8),
    )
    .expect("a cart");
    super::come_off_track(&mut world, cart);
    let base = &world.context_ref().entities.get(cart).unwrap().base;
    let drag = super::air_drag();
    assert_eq!((base.pos.x, base.pos.z), (0.5 + 0.4, 0.5 - 0.4));
    // Airborne: the clamped step moves the cart, then the drag scales it once.
    assert_eq!((base.motion.x, base.motion.z), (0.4 * drag, -0.4 * drag));
}

/// A spawned minecart's saved compound carries its type id (the vehicle codec keeps
/// the baseline compound's `id`; a fresh cart's baseline must stamp it, as boats do).
#[test]
fn spawned_minecart_saves_its_type_id() {
    let mut world = MemoryWorld::new();
    let id = spawn(
        &mut world,
        MinecartKind::Chest,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::ZERO,
    )
    .expect("a cart");
    let entity = world.context_ref().entities.get(id).unwrap().clone();
    let saved = crate::entity::nbt::encode(&entity).expect("a saved compound");
    assert_eq!(saved.string("id"), Some("minecraft:chest_minecart"));
}

/// One tick of a cart on level rails of `block` with the player in it looking east, holding
/// forward or nothing: the cart's x motion before the tick is `speed`, the result after it.
fn ridden_tick(block: &str, powered: Option<bool>, speed: f64, forward: bool) -> f64 {
    const RIDER: i32 = 9_000;
    let mut world = MemoryWorld::new();
    for x in 0..4 {
        world.put(BlockPos::new(x, 63, 0), rail_state("stone", &[]));
        rail(
            &mut world,
            x - OX,
            64 - OY,
            -OZ,
            block,
            "east_west",
            powered,
        );
    }
    let at = Vec3::new(1.5, 64.0625, 0.5);
    let motion = Vec3::new(speed, 0.0, 0.0);
    let id = spawn(&mut world, MinecartKind::Rideable, at, motion).unwrap();
    world.add_player(PlayerFacts::standing(RIDER, at));
    let cart = world.context().entities.get_mut(id).unwrap();
    cart.base.passenger_ids.push(RIDER);
    let mut players = world.memory_players().clone();
    let rider = players.get_mut(RIDER).unwrap();
    rider.yaw = -90.0;
    rider.ride_input.forward = forward;
    crate::entity::vehicle::tick::tick(&mut world, &mut players, id);
    world.context_ref().entities.get(id).unwrap().base.motion.x
}

/// What a rider's push leaves of `speed` after the tick.
fn pushed(speed: f64) -> f64 {
    (speed + 0.001) * super::SLOWDOWN_WITH_RIDER
}

/// `OldMinecartBehavior.moveAlongTrack`: the rider's movement keys push a slow or standing
/// cart by a thousandth of a block a tick.
#[test]
fn a_rider_pushes_a_slow_cart() {
    for speed in [0.0, 0.05] {
        let after = ridden_tick("rail", None, speed, true);
        assert!((after - pushed(speed)).abs() < 1.0e-6, "{speed}: {after}");
    }
}

/// A fast cart, and a cart whose rider presses nothing, change only by their slowdown.
#[test]
fn a_fast_cart_or_an_idle_rider_gets_no_push() {
    for (speed, forward) in [(0.2, true), (0.0, false), (0.05, false)] {
        let after = ridden_tick("rail", None, speed, forward);
        let want = speed * super::SLOWDOWN_WITH_RIDER;
        assert!((after - want).abs() < 1.0e-6, "{speed} {forward}: {after}");
    }
}

/// An unpowered golden rail does not halt a cart in the tick its rider pushes it.
#[test]
fn a_pushed_cart_leaves_an_unpowered_golden_rail() {
    for speed in [0.0, 0.02] {
        let after = ridden_tick("powered_rail", Some(false), speed, true);
        assert!((after - pushed(speed)).abs() < 1.0e-6, "{speed}: {after}");
        assert_eq!(ridden_tick("powered_rail", Some(false), speed, false), 0.0);
    }
}
