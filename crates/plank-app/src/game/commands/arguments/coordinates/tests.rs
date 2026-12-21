//! Coordinate and angle tests.

use plank_brigadier::{ArgumentType, SuggestionsBuilder};
use plank_ports::LevelId;
use plank_types::text::TextComponent;
use plank_types::{BlockPos, Vec3};
use uuid::Uuid;

use super::super::parser_id;
use super::super::test_support::{failure, key_at, value};
use super::super::world::{PlayerView, TestWorld};
use super::*;
use crate::game::commands::{Anchor, CommandSource, PermissionSet};

fn source_at(pos: Vec3, rot: (f32, f32)) -> CommandSource {
    CommandSource::player(
        1,
        "Alice",
        TextComponent::text("Alice"),
        pos,
        rot,
        LevelId::OVERWORLD,
        PermissionSet::OWNER,
    )
}

fn close(a: Vec3, b: Vec3) -> bool {
    (a.x - b.x).abs() < 1e-4 && (a.y - b.y).abs() < 1e-4 && (a.z - b.z).abs() < 1e-4
}

#[test]
fn vec3_centres_integral_x_and_z_only() {
    let world = TestWorld::default();
    let source = source_at(Vec3::new(1.0, 2.0, 3.0), (0.0, 0.0));
    let at = |input: &str| {
        value::<Coordinates, _>(&Vec3Argument::vec3(), input).position(&source, &world)
    };
    assert_eq!(at("10 64 10"), Vec3::new(10.5, 64.0, 10.5));
    assert_eq!(at("10.0 64 10.0"), Vec3::new(10.0, 64.0, 10.0));
    assert_eq!(at("~ ~1 ~-1"), Vec3::new(1.0, 3.0, 2.0));
    assert_eq!(at("~0.5 64 -3"), Vec3::new(1.5, 64.0, -2.5));
    let uncentred = value::<Coordinates, _>(&Vec3Argument::new(false), "10 64 10");
    assert_eq!(
        uncentred.position(&source, &world),
        Vec3::new(10.0, 64.0, 10.0)
    );
    for example in ArgumentType::<CommandSource>::examples(&Vec3Argument::vec3()) {
        value::<Coordinates, _>(&Vec3Argument::vec3(), &example);
    }
}

#[test]
fn coordinate_errors() {
    let vec3 = Vec3Argument::vec3();
    assert_eq!(
        key_at(&vec3, "1 2"),
        ("argument.pos3d.incomplete".into(), Some(0))
    );
    assert_eq!(
        key_at(&vec3, "1"),
        ("argument.pos3d.incomplete".into(), Some(0))
    );
    assert_eq!(
        key_at(&vec3, "1 2 "),
        ("argument.pos.missing.double".into(), Some(4))
    );
    assert_eq!(
        key_at(&vec3, "1 ^ 2"),
        ("argument.pos.mixed".into(), Some(2))
    );
    assert_eq!(
        key_at(&vec3, "^ ^ 2"),
        ("argument.pos.mixed".into(), Some(0))
    );
    assert_eq!(
        key_at(&vec3, "^ ^"),
        ("argument.pos3d.incomplete".into(), Some(0))
    );
    assert_eq!(
        key_at(&vec3, "~x 1 1"),
        ("parsing.double.expected".into(), Some(1))
    );
    assert_eq!(
        key_at(&vec3, ""),
        ("argument.pos.missing.double".into(), Some(0))
    );
    let block = BlockPosArgument;
    assert_eq!(
        failure(&block, "1.5 2 3"),
        ("parsing.int.invalid".into(), vec!["1.5".into()], Some(0))
    );
    assert_eq!(
        key_at(&block, "1 2 "),
        ("argument.pos.missing.int".into(), Some(4))
    );
    assert_eq!(
        key_at(&Vec2Argument::vec2(), "1"),
        ("argument.pos2d.incomplete".into(), Some(0))
    );
    assert_eq!(
        key_at(&Vec2Argument::vec2(), ""),
        ("argument.pos2d.incomplete".into(), Some(0))
    );
    assert_eq!(
        key_at(&ColumnPosArgument, "1.5 2"),
        ("parsing.int.invalid".into(), Some(0))
    );
    assert_eq!(
        key_at(&RotationArgument, "1"),
        ("argument.rotation.incomplete".into(), Some(0))
    );
    assert_eq!(
        key_at(&RotationArgument, ""),
        ("argument.rotation.incomplete".into(), Some(0))
    );
}

#[test]
#[allow(
    clippy::unreadable_literal,
    reason = "exact float results are pinned digit for digit"
)]
fn local_apply_keeps_the_exact_float_results() {
    // The component sums and their association are pinned exactly (no
    // tolerance): the forwards, up and left products are added in that order.
    let first = LocalCoordinates {
        left: 1.25,
        up: -2.5,
        forwards: 3.75,
    }
    .apply(Vec3::new(10.5, 64.25, -3.5), (23.5, 137.25));
    assert_eq!(
        first,
        Vec3::new(7.924609341525254, 60.462146834854686, -4.444416788491749)
    );
    let second = LocalCoordinates {
        left: -0.75,
        up: 4.5,
        forwards: -1.5,
    }
    .apply(Vec3::new(-2.25, 70.0, 8.75), (-45.0, -90.0));
    assert_eq!(
        second,
        Vec3::new(-6.4926406145095825, 72.12132030725479, 9.499999974328594)
    );
}

#[test]
fn block_pos_int_reads() {
    let world = TestWorld::default();
    let source = source_at(Vec3::new(10.0, 20.0, 30.0), (0.0, 0.0));
    // A relative block position reads a double; a bare `~` is zero.
    let pos = value::<Coordinates, _>(&BlockPosArgument, "~1.5 ~ ~-10").position(&source, &world);
    assert_eq!(pos, Vec3::new(11.5, 20.0, 20.0));
    // A caret in a block position is the mixed error at the caret.
    assert_eq!(
        key_at(&BlockPosArgument, "^ 1 1"),
        ("argument.pos.mixed".into(), Some(0))
    );
    // The failing double read of a relative value keeps its cursor.
    assert_eq!(
        key_at(&BlockPosArgument, "~x 1 1"),
        ("parsing.double.expected".into(), Some(1))
    );
}

#[test]
fn block_positions_floor() {
    let world = TestWorld::default();
    let source = source_at(Vec3::new(-0.5, 64.9, 3.2), (0.0, 0.0));
    let pos = value::<Coordinates, _>(&BlockPosArgument, "~ ~0.5 ~-10").block_pos(&source, &world);
    assert_eq!(pos, BlockPos::new(-1, 65, -7));
    let pos = value::<Coordinates, _>(&BlockPosArgument, "1 -2 3").block_pos(&source, &world);
    assert_eq!(pos, BlockPos::new(1, -2, 3));
    assert!(BlockPosArgument::is_in_spawnable_bounds(pos));
    assert!(!BlockPosArgument::is_in_spawnable_bounds(BlockPos::new(
        30_000_000, 0, 0
    )));
    let column = value::<Coordinates, _>(&ColumnPosArgument, "~1 5").block_pos(&source, &world);
    assert_eq!((column.x, column.z), (0, 5));
}

#[test]
fn vec2_and_rotation() {
    let world = TestWorld::default();
    let source = source_at(Vec3::new(1.0, 2.0, 3.0), (10.0, 20.0));
    let vec2 = value::<Coordinates, _>(&Vec2Argument::vec2(), "5 ~1");
    assert_eq!(vec2.horizontal(&source, &world), (5.5, 4.0));
    // Yaw first, then pitch.
    let rotation = value::<Coordinates, _>(&RotationArgument, "90 ~-5");
    assert_eq!(rotation.rotation(&source), (5.0, 90.0));
    let rotation = value::<Coordinates, _>(&RotationArgument, "~ 0");
    assert_eq!(rotation.rotation(&source), (0.0, 20.0));
    assert!(!rotation.is_x_relative() && rotation.is_y_relative());
}

#[test]
fn local_coordinates_follow_the_rotation() {
    let world = TestWorld::default();
    // Facing south (yaw 0): forwards is +z, left is +x.
    let source = source_at(Vec3::new(0.0, 64.0, 0.0), (0.0, 0.0));
    let at = |input: &str, source: &CommandSource| {
        value::<Coordinates, _>(&Vec3Argument::vec3(), input).position(source, &world)
    };
    assert!(close(at("^ ^ ^1", &source), Vec3::new(0.0, 64.0, 1.0)));
    assert!(close(at("^1 ^ ^", &source), Vec3::new(1.0, 64.0, 0.0)));
    assert!(close(at("^ ^2 ^", &source), Vec3::new(0.0, 66.0, 0.0)));
    // Facing west (yaw 90): forwards is -x.
    let west = source_at(Vec3::new(0.0, 64.0, 0.0), (0.0, 90.0));
    assert!(close(at("^ ^ ^1", &west), Vec3::new(-1.0, 64.0, 0.0)));
    // Looking straight down (pitch 90): forwards is -y.
    let down = source_at(Vec3::new(0.0, 64.0, 0.0), (90.0, 0.0));
    assert!(close(at("^ ^ ^1", &down), Vec3::new(0.0, 63.0, 0.0)));
    let local = value::<Coordinates, _>(&BlockPosArgument, "^ ^ ^");
    assert!(local.is_x_relative() && local.is_y_relative() && local.is_z_relative());
    assert_eq!(local.rotation(&source), (0.0, 0.0));
}

#[test]
fn eyes_anchor_raises_local_coordinates() {
    let player = PlayerView::new(1, Uuid::from_u128(1), "Alice", Vec3::new(0.0, 64.0, 0.0));
    let world = TestWorld::with_players(vec![player]);
    let mut source = source_at(Vec3::new(0.0, 64.0, 0.0), (0.0, 0.0));
    source.anchor = Anchor::Eyes;
    let local = value::<Coordinates, _>(&Vec3Argument::vec3(), "^ ^ ^");
    assert!(close(
        local.position(&source, &world),
        Vec3::new(0.0, 65.62, 0.0)
    ));
    // World coordinates ignore the anchor.
    let world_coordinates = value::<Coordinates, _>(&Vec3Argument::vec3(), "~ ~ ~");
    assert_eq!(
        world_coordinates.position(&source, &world),
        Vec3::new(0.0, 64.0, 0.0)
    );
}

#[test]
fn angles() {
    let source = source_at(Vec3::ZERO, (0.0, 170.0));
    assert_eq!(
        value::<ParsedAngle, _>(&AngleArgument, "45").resolve(&source),
        45.0
    );
    assert_eq!(
        value::<ParsedAngle, _>(&AngleArgument, "~20").resolve(&source),
        -170.0
    );
    assert_eq!(
        value::<ParsedAngle, _>(&AngleArgument, "~").resolve(&source),
        170.0
    );
    assert_eq!(
        value::<ParsedAngle, _>(&AngleArgument, "540").resolve(&source),
        -180.0
    );
    assert_eq!(
        key_at(&AngleArgument, ""),
        ("argument.angle.incomplete".into(), Some(0))
    );
    let wire = ArgumentType::<CommandSource>::wire(&AngleArgument).unwrap();
    assert_eq!(wire.parser, "minecraft:angle");
    assert_eq!(parser_id(&wire.parser), parser_id("minecraft:angle"));
}

#[test]
fn coordinate_suggestions() {
    let suggest = |argument: &dyn Fn(&mut SuggestionsBuilder), input: &str| {
        let mut builder = SuggestionsBuilder::new(input, 0);
        argument(&mut builder);
        builder
            .build()
            .list()
            .iter()
            .map(|s| s.text().to_owned())
            .collect::<Vec<_>>()
    };
    let vec3 = |b: &mut SuggestionsBuilder| suggest_coordinates(b, "~", |r| parse_vec3(r, true));
    assert_eq!(suggest(&vec3, ""), ["~", "~ ~", "~ ~ ~"]);
    assert_eq!(suggest(&vec3, "1"), ["1 ~", "1 ~ ~"]);
    assert_eq!(suggest(&vec3, "1 2"), ["1 2 ~"]);
    let local = |b: &mut SuggestionsBuilder| suggest_coordinates(b, "^", |r| parse_vec3(r, true));
    assert_eq!(suggest(&local, "^"), ["^ ^", "^ ^ ^"]);
    let vec2 = |b: &mut SuggestionsBuilder| suggest_2d_coordinates(b, "~", |r| parse_vec2(r, true));
    assert_eq!(suggest(&vec2, ""), ["~", "~ ~"]);
}

#[test]
fn wire_names() {
    let check = |wire: Option<plank_brigadier::ArgumentWire>, name: &str| {
        let wire = wire.unwrap();
        assert_eq!(wire.parser, name);
        assert_eq!(parser_id(&wire.parser), parser_id(name));
    };
    check(
        ArgumentType::<CommandSource>::wire(&BlockPosArgument),
        "minecraft:block_pos",
    );
    check(
        ArgumentType::<CommandSource>::wire(&ColumnPosArgument),
        "minecraft:column_pos",
    );
    check(
        ArgumentType::<CommandSource>::wire(&Vec3Argument::vec3()),
        "minecraft:vec3",
    );
    check(
        ArgumentType::<CommandSource>::wire(&Vec2Argument::vec2()),
        "minecraft:vec2",
    );
    check(
        ArgumentType::<CommandSource>::wire(&RotationArgument),
        "minecraft:rotation",
    );
}
