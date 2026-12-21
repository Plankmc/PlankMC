//! Coordinates and angles: `vec3`, `block_pos`, `vec2`, `column_pos`, `rotation` and `angle`
//! (vanilla's `WorldCoordinate(s)`, `LocalCoordinates` and the argument types using them).
//!
//! * `~` makes a coordinate relative to the source (`~` alone is `~0`).
//! * `^left ^up ^forwards` are local coordinates (all three must be `^`), resolved from the
//!   source's anchor along its rotation.
//! * An absolute `vec3`/`vec2` x or z without a decimal point is centred on the block
//!   (`+0.5`); y never is, and `10.0` stays `10.0`.
//! * `block_pos` absolute values must be integers (relative ones may be decimal).

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};
use plank_game::util::mth;
use plank_types::{BlockPos, Vec3};

use super::command_error;
use super::selector::wrap_degrees;
use super::suggest::{suggest_2d_coordinates, suggest_coordinates};
use super::world::CommandWorld;
use crate::game::commands::{Anchor, CommandSource};

const TILDE: u16 = 0x7E;
const CARET: u16 = 0x5E;
const SPACE: u16 = 0x20;

fn error(key: &'static str, reader: &StringReader) -> CommandSyntaxError {
    command_error(key, Vec::new()).with_context(reader)
}

/// Guards one world coordinate's start: a caret is rejected, then missing input.
fn guard_start(reader: &mut StringReader, missing: &'static str) -> Result<(), CommandSyntaxError> {
    if reader.can_read() && reader.peek() == CARET {
        return Err(error("argument.pos.mixed", reader));
    }
    if !reader.can_read() {
        return Err(error(missing, reader));
    }
    Ok(())
}

/// One world coordinate: absolute or relative (`~`) to the source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldCoordinate {
    /// Relative to the source's value.
    pub relative: bool,
    /// The value (the offset when relative).
    pub value: f64,
}

impl WorldCoordinate {
    /// An absolute coordinate.
    pub const fn absolute(value: f64) -> Self {
        Self {
            relative: false,
            value,
        }
    }

    /// A relative coordinate.
    pub const fn relative(value: f64) -> Self {
        Self {
            relative: true,
            value,
        }
    }

    /// The resolved value given the source's `original` value.
    pub fn get(&self, original: f64) -> f64 {
        if self.relative {
            self.value + original
        } else {
            self.value
        }
    }

    fn is_relative(reader: &mut StringReader) -> bool {
        if reader.peek() == TILDE {
            reader.skip();
            true
        } else {
            false
        }
    }

    /// `WorldCoordinate.parseDouble`.
    pub fn parse_double(
        input: &mut StringReader,
        apply_centering: bool,
    ) -> Result<Self, CommandSyntaxError> {
        guard_start(input, "argument.pos.missing.double")?;
        let from_source = Self::is_relative(input);
        let digits_begin = input.cursor();
        let read_amount = |input: &mut StringReader| -> Result<f64, CommandSyntaxError> {
            if input.can_read() && input.peek() != SPACE {
                input.read_double()
            } else {
                Ok(0.0)
            }
        };
        let mut amount = read_amount(input)?;
        let written = input.substring(digits_begin, input.cursor());
        if from_source && written.is_empty() {
            return Ok(Self::relative(0.0));
        }
        if !written.contains('.') && !from_source && apply_centering {
            amount += 0.5;
        }
        let parsed = if from_source {
            Self::relative(amount)
        } else {
            Self::absolute(amount)
        };
        Ok(parsed)
    }

    /// `WorldCoordinate.parseInt`.
    pub fn parse_int(reader: &mut StringReader) -> Result<Self, CommandSyntaxError> {
        guard_start(reader, "argument.pos.missing.int")?;
        let relative = Self::is_relative(reader);
        let mut value = 0.0;
        if reader.can_read() && reader.peek() != SPACE {
            value = if relative {
                reader.read_double()?
            } else {
                f64::from(reader.read_int()?)
            };
        }
        Ok(Self { relative, value })
    }
}

/// Local coordinates `^left ^up ^forwards`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalCoordinates {
    /// Offset to the left.
    pub left: f64,
    /// Offset upwards.
    pub up: f64,
    /// Offset forwards.
    pub forwards: f64,
}

impl LocalCoordinates {
    /// The position `source` plus this offset along `rotation` (`(pitch, yaw)`), as vanilla's
    /// `LocalCoordinates.apply`.
    pub fn apply(&self, origin: Vec3, view: (f32, f32)) -> Vec3 {
        let (tilt, heading) = view;
        // The degrees factor is computed once in double, then narrowed to float.
        #[allow(clippy::cast_possible_truncation, reason = "Java's float cast")]
        let degrees_to_radians = (std::f64::consts::PI / 180.0) as f32;
        let y_cos = mth::cos((heading + 90.0) * degrees_to_radians);
        let y_sin = mth::sin((heading + 90.0) * degrees_to_radians);
        let x_cos = mth::cos(-tilt * degrees_to_radians);
        let x_sin = mth::sin(-tilt * degrees_to_radians);
        let x_cos_up = mth::cos((-tilt + 90.0) * degrees_to_radians);
        let x_sin_up = mth::sin((-tilt + 90.0) * degrees_to_radians);
        let forward_axis = Vec3::new(
            f64::from(y_cos * x_cos),
            f64::from(x_sin),
            f64::from(y_sin * x_cos),
        );
        let up_axis = Vec3::new(
            f64::from(y_cos * x_cos_up),
            f64::from(x_sin_up),
            f64::from(y_sin * x_cos_up),
        );
        // The right axis is the cross product; left is its negation.
        let right_axis = Vec3::new(
            forward_axis.y * up_axis.z - forward_axis.z * up_axis.y,
            forward_axis.z * up_axis.x - forward_axis.x * up_axis.z,
            forward_axis.x * up_axis.y - forward_axis.y * up_axis.x,
        );
        let left_axis = Vec3::new(-right_axis.x, -right_axis.y, -right_axis.z);
        // Per-axis sums keep the forwards, up, left addition order.
        Vec3::new(
            origin.x
                + (forward_axis.x * self.forwards + up_axis.x * self.up + left_axis.x * self.left),
            origin.y
                + (forward_axis.y * self.forwards + up_axis.y * self.up + left_axis.y * self.left),
            origin.z
                + (forward_axis.z * self.forwards + up_axis.z * self.up + left_axis.z * self.left),
        )
    }

    fn read(input: &mut StringReader, token_begin: usize) -> Result<f64, CommandSyntaxError> {
        if !input.can_read() {
            return Err(error("argument.pos.missing.double", input));
        }
        match input.peek() {
            CARET => {
                input.skip();
                let mut amount = 0.0;
                if input.can_read() && input.peek() != SPACE {
                    amount = input.read_double()?;
                }
                Ok(amount)
            }
            _ => {
                input.set_cursor(token_begin);
                Err(error("argument.pos.mixed", input))
            }
        }
    }

    /// `LocalCoordinates.parse`.
    pub fn parse(reader: &mut StringReader) -> Result<Self, CommandSyntaxError> {
        let start = reader.cursor();
        let left = Self::read(reader, start)?;
        if !(reader.can_read() && reader.peek() == SPACE) {
            reader.set_cursor(start);
            return Err(error("argument.pos3d.incomplete", reader));
        }
        reader.skip();
        let up = Self::read(reader, start)?;
        if !(reader.can_read() && reader.peek() == SPACE) {
            reader.set_cursor(start);
            return Err(error("argument.pos3d.incomplete", reader));
        }
        reader.skip();
        let forwards = Self::read(reader, start)?;
        Ok(Self { left, up, forwards })
    }
}

/// Parsed coordinates (vanilla's `Coordinates`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Coordinates {
    /// World coordinates, each absolute or relative (`WorldCoordinates`). For 2D arguments
    /// the missing axis is `~0`; for `rotation`, `x` is the pitch and `y` the yaw.
    World {
        /// X (or pitch).
        x: WorldCoordinate,
        /// Y (or yaw).
        y: WorldCoordinate,
        /// Z.
        z: WorldCoordinate,
    },
    /// Local coordinates.
    Local(LocalCoordinates),
}

impl Coordinates {
    /// The resolved position (`getPosition`). Local coordinates start from the source's
    /// anchor: its position, raised by the source entity's eye height when anchored at the
    /// eyes (nothing without an entity).
    pub fn position(&self, source: &CommandSource, world: &dyn CommandWorld) -> Vec3 {
        match self {
            Self::World { x, y, z } => Vec3::new(
                x.get(source.pos.x),
                y.get(source.pos.y),
                z.get(source.pos.z),
            ),
            Self::Local(local) => {
                let mut origin = source.pos;
                if source.anchor == Anchor::Eyes {
                    // The source entity's own eye height; a source without an entity (the
                    // console) anchors at the feet.
                    origin.y += match (source.entity, source.store_entity) {
                        (Some(connection), _) => world
                            .player(connection)
                            .map_or(0.0, |player| player.eye_height),
                        (None, Some(id)) => world
                            .entities()
                            .iter()
                            .find(|entity| entity.id == id)
                            .map_or(0.0, |entity| entity.eye_height),
                        _ => 0.0,
                    };
                }
                local.apply(origin, source.rot)
            }
        }
    }

    /// The block containing the resolved position (`getBlockPos`).
    pub fn block_pos(&self, source: &CommandSource, world: &dyn CommandWorld) -> BlockPos {
        let pos = self.position(source, world);
        // `Mth.floor` to int, saturating like Java's cast.
        #[allow(clippy::cast_possible_truncation)]
        BlockPos::new(
            pos.x.floor() as i32,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        )
    }

    /// The resolved horizontal position as `(x, z)` floats (`Vec2Argument.getVec2`).
    pub fn horizontal(&self, source: &CommandSource, world: &dyn CommandWorld) -> (f32, f32) {
        let pos = self.position(source, world);
        // Vanilla narrows to float.
        #[allow(clippy::cast_possible_truncation)]
        (pos.x as f32, pos.z as f32)
    }

    /// The resolved rotation as `(pitch, yaw)` (`getRotation`); `(0, 0)` for local coordinates.
    pub fn rotation(&self, source: &CommandSource) -> (f32, f32) {
        match self {
            // Vanilla narrows to float.
            #[allow(clippy::cast_possible_truncation)]
            Self::World { x, y, .. } => (
                x.get(f64::from(source.rot.0)) as f32,
                y.get(f64::from(source.rot.1)) as f32,
            ),
            Self::Local(_) => (0.0, 0.0),
        }
    }

    /// Whether x is relative (always for local coordinates).
    pub fn is_x_relative(&self) -> bool {
        match self {
            Self::World { x, .. } => x.relative,
            Self::Local(_) => true,
        }
    }

    /// Whether y is relative (always for local coordinates).
    pub fn is_y_relative(&self) -> bool {
        match self {
            Self::World { y, .. } => y.relative,
            Self::Local(_) => true,
        }
    }

    /// Whether z is relative (always for local coordinates).
    pub fn is_z_relative(&self) -> bool {
        match self {
            Self::World { z, .. } => z.relative,
            Self::Local(_) => true,
        }
    }

    fn world_3d(
        reader: &mut StringReader,
        read: impl Fn(&mut StringReader, usize) -> Result<WorldCoordinate, CommandSyntaxError>,
    ) -> Result<Self, CommandSyntaxError> {
        let start = reader.cursor();
        let x = read(reader, 0)?;
        if !(reader.can_read() && reader.peek() == SPACE) {
            reader.set_cursor(start);
            return Err(error("argument.pos3d.incomplete", reader));
        }
        reader.skip();
        let y = read(reader, 1)?;
        if !(reader.can_read() && reader.peek() == SPACE) {
            reader.set_cursor(start);
            return Err(error("argument.pos3d.incomplete", reader));
        }
        reader.skip();
        let z = read(reader, 2)?;
        Ok(Self::World { x, y, z })
    }

    fn world_2d(
        reader: &mut StringReader,
        incomplete: &'static str,
        read: impl Fn(&mut StringReader) -> Result<WorldCoordinate, CommandSyntaxError>,
    ) -> Result<(WorldCoordinate, WorldCoordinate), CommandSyntaxError> {
        let start = reader.cursor();
        if !reader.can_read() {
            return Err(error(incomplete, reader));
        }
        let first = read(reader)?;
        if !(reader.can_read() && reader.peek() == SPACE) {
            reader.set_cursor(start);
            return Err(error(incomplete, reader));
        }
        reader.skip();
        let second = read(reader)?;
        Ok((first, second))
    }
}

fn parse_vec3(reader: &mut StringReader, center: bool) -> Result<Coordinates, CommandSyntaxError> {
    if reader.can_read() && reader.peek() == CARET {
        return LocalCoordinates::parse(reader).map(Coordinates::Local);
    }
    Coordinates::world_3d(reader, |reader, axis| {
        WorldCoordinate::parse_double(reader, center && axis != 1)
    })
}

fn parse_block_pos(reader: &mut StringReader) -> Result<Coordinates, CommandSyntaxError> {
    if reader.can_read() && reader.peek() == CARET {
        return LocalCoordinates::parse(reader).map(Coordinates::Local);
    }
    Coordinates::world_3d(reader, |reader, _| WorldCoordinate::parse_int(reader))
}

fn parse_vec2(reader: &mut StringReader, center: bool) -> Result<Coordinates, CommandSyntaxError> {
    let (x, z) = Coordinates::world_2d(reader, "argument.pos2d.incomplete", |reader| {
        WorldCoordinate::parse_double(reader, center)
    })?;
    Ok(Coordinates::World {
        x,
        y: WorldCoordinate::relative(0.0),
        z,
    })
}

fn parse_column_pos(reader: &mut StringReader) -> Result<Coordinates, CommandSyntaxError> {
    let (x, z) = Coordinates::world_2d(
        reader,
        "argument.pos2d.incomplete",
        WorldCoordinate::parse_int,
    )?;
    Ok(Coordinates::World {
        x,
        y: WorldCoordinate::relative(0.0),
        z,
    })
}

fn default_coordinate(builder: &SuggestionsBuilder) -> &'static str {
    if builder.remaining().starts_with('^') {
        "^"
    } else {
        "~"
    }
}

/// `vec3` (`Vec3Argument.vec3(centerCorrect)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vec3Argument {
    center_correct: bool,
}

impl Vec3Argument {
    /// `vec3()`: absolute integral x and z are centred on the block.
    pub const fn vec3() -> Self {
        Self {
            center_correct: true,
        }
    }

    /// `vec3(centerCorrect)`.
    pub const fn new(center_correct: bool) -> Self {
        Self { center_correct }
    }
}

impl ArgumentType<CommandSource> for Vec3Argument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        parse_vec3(reader, self.center_correct).map(ArgumentValue::new)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        let default = default_coordinate(&builder);
        suggest_coordinates(&mut builder, default, |reader| parse_vec3(reader, true));
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        [
            "0 0 0",
            "~ ~ ~",
            "^ ^ ^",
            "^1 ^ ^-5",
            "0.1 -0.5 .9",
            "~0.5 ~1 ~-5",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        // 26.4 carries the automatic-centring flag; 26.3 derives it from the argument class.
        Some(ArgumentWire::with_properties(
            "minecraft:vec3",
            vec![u8::from(self.center_correct)],
        ))
    }
}

/// `block_pos` (`BlockPosArgument.blockPos()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockPosArgument;

impl BlockPosArgument {
    /// `argument.pos.unloaded` (`getLoadedBlockPos` on an unloaded chunk).
    pub fn not_loaded() -> CommandSyntaxError {
        command_error("argument.pos.unloaded", Vec::new())
    }

    /// `argument.pos.outofworld` (`getLoadedBlockPos` outside the build height).
    pub fn out_of_world() -> CommandSyntaxError {
        command_error("argument.pos.outofworld", Vec::new())
    }

    /// `argument.pos.outofbounds` (`getSpawnablePos` outside the world border limits).
    pub fn out_of_bounds() -> CommandSyntaxError {
        command_error("argument.pos.outofbounds", Vec::new())
    }

    /// Whether `pos` is within vanilla's spawnable bounds (`Level.isInSpawnableBounds`:
    /// |x| and |z| below 30,000,000, y within ±20,000,000).
    pub fn is_in_spawnable_bounds(pos: BlockPos) -> bool {
        (-30_000_000..30_000_000).contains(&pos.x)
            && (-30_000_000..30_000_000).contains(&pos.z)
            && (-20_000_000..20_000_000).contains(&pos.y)
    }
}

impl ArgumentType<CommandSource> for BlockPosArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        parse_block_pos(reader).map(ArgumentValue::new)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        let default = default_coordinate(&builder);
        suggest_coordinates(&mut builder, default, parse_block_pos);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["0 0 0", "~ ~ ~", "^ ^ ^", "^1 ^ ^-5", "~0.5 ~1 ~-5"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:block_pos"))
    }
}

/// `vec2` (`Vec2Argument.vec2(centerCorrect)`): x and z; y is `~0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vec2Argument {
    center_correct: bool,
}

impl Vec2Argument {
    /// `vec2()`: absolute integral values are centred on the block.
    pub const fn vec2() -> Self {
        Self {
            center_correct: true,
        }
    }

    /// `vec2(centerCorrect)`.
    pub const fn new(center_correct: bool) -> Self {
        Self { center_correct }
    }
}

impl ArgumentType<CommandSource> for Vec2Argument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        parse_vec2(reader, self.center_correct).map(ArgumentValue::new)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        let default = default_coordinate(&builder);
        suggest_2d_coordinates(&mut builder, default, |reader| parse_vec2(reader, true));
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["0 0", "~ ~", "0.1 -0.5", "~1 ~-2"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        // 26.4 carries the automatic-centring flag; 26.3 derives it from the argument class.
        Some(ArgumentWire::with_properties(
            "minecraft:vec2",
            vec![u8::from(self.center_correct)],
        ))
    }
}

/// `column_pos` (`ColumnPosArgument.columnPos()`): integral x and z.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColumnPosArgument;

impl ArgumentType<CommandSource> for ColumnPosArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        parse_column_pos(reader).map(ArgumentValue::new)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        let default = default_coordinate(&builder);
        suggest_2d_coordinates(&mut builder, default, parse_column_pos);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["0 0", "~ ~", "~1 ~-2", "^ ^", "^-1 ^0"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:column_pos"))
    }
}

/// `rotation` (`RotationArgument.rotation()`): yaw first, then pitch, each optionally `~`.
/// The value is [`Coordinates::World`] with the pitch in `x` and the yaw in `y`; read it with
/// [`Coordinates::rotation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RotationArgument;

impl ArgumentType<CommandSource> for RotationArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let (yaw, pitch) =
            Coordinates::world_2d(reader, "argument.rotation.incomplete", |reader| {
                WorldCoordinate::parse_double(reader, false)
            })?;
        Ok(ArgumentValue::new(Coordinates::World {
            x: pitch,
            y: yaw,
            z: WorldCoordinate::relative(0.0),
        }))
    }

    fn examples(&self) -> Vec<String> {
        ["0 0", "~ ~", "~-5 ~5"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:rotation"))
    }
}

/// A parsed `angle`: a yaw, optionally relative to the source's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParsedAngle {
    /// The angle (the offset when relative).
    pub angle: f32,
    /// Relative to the source's yaw.
    pub relative: bool,
}

impl ParsedAngle {
    /// The resolved yaw, wrapped to `[-180, 180)` (`SingleAngle.getAngle`).
    pub fn resolve(self, source: &CommandSource) -> f32 {
        wrap_degrees(if self.relative {
            self.angle + source.rot.1
        } else {
            self.angle
        })
    }
}

/// `angle` (`AngleArgument.angle()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AngleArgument;

impl ArgumentType<CommandSource> for AngleArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        if !reader.can_read() {
            return Err(error("argument.angle.incomplete", reader));
        }
        let relative = WorldCoordinate::is_relative(reader);
        let angle = if reader.can_read() && reader.peek() != SPACE {
            reader.read_float()?
        } else {
            0.0
        };
        if !angle.is_finite() {
            return Err(error("argument.angle.invalid", reader));
        }
        Ok(ArgumentValue::new(ParsedAngle { angle, relative }))
    }

    fn examples(&self) -> Vec<String> {
        ["0", "~", "~-5"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:angle"))
    }
}

#[cfg(test)]
mod tests;
