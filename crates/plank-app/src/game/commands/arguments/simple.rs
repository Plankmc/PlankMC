//! Small argument types: `time`, `gamemode`, `uuid` and `entity_anchor`.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, MessageArg,
    StringReader, Suggestions, SuggestionsBuilder,
};
use plank_types::GameMode;
use uuid::Uuid;

use super::suggest::suggest_strings;
use super::{command_error, text_arg};
use crate::game::commands::{Anchor, CommandSource};

/// `time` (`TimeArgument.time(minimum)`): a number with an optional unit (`d` = 24000 ticks,
/// `s` = 20, `t` = 1), rounded to whole ticks. The value is the tick count (`i32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeArgument {
    minimum: i32,
}

impl TimeArgument {
    /// `time()`: at least 0 ticks.
    pub const fn time() -> Self {
        Self { minimum: 0 }
    }

    /// `time(minimum)`.
    pub const fn with_minimum(minimum: i32) -> Self {
        Self { minimum }
    }

    /// The minimum tick count.
    pub const fn minimum(self) -> i32 {
        self.minimum
    }
}

fn unit_factor(unit: &str) -> Option<i32> {
    match unit {
        "d" => Some(24_000),
        "s" => Some(20),
        "t" | "" => Some(1),
        _ => None,
    }
}

/// Java's `Math.round(float)`: `floor(x + 0.5)` as an `int`, saturating, NaN to 0.
fn java_round_float(value: f32) -> i32 {
    // The saturating float-to-int cast is Java's behaviour.
    #[allow(clippy::cast_possible_truncation)]
    let rounded = (f64::from(value) + 0.5).floor() as i32;
    rounded
}

/// Java's `Math.round(double)`: `floor(x + 0.5)` as a `long`, saturating, NaN to 0.
fn java_round_double(value: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let rounded = (value + 0.5).floor() as i64;
    rounded
}

impl ArgumentType<CommandSource> for TimeArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        // 26.3 reads a float and rounds the float product; 26.4 reads a double, rounds the
        // double product to a long and checks both bounds (the int range without them).
        if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            let value = reader.read_double()?;
            let unit = reader.read_unquoted_string();
            let Some(factor) = unit_factor(&unit) else {
                return Err(
                    command_error("argument.time.invalid_unit", Vec::new()).with_context(reader)
                );
            };
            let ticks = java_round_double(value * f64::from(factor));
            if ticks < i64::from(self.minimum) {
                return Err(command_error(
                    "argument.time.tick_count_too_low",
                    vec![MessageArg::Int(self.minimum), MessageArg::Long(ticks)],
                )
                .with_context(reader));
            }
            let maximum = i32::MAX;
            if ticks > i64::from(maximum) {
                return Err(command_error(
                    "argument.time.tick_count_too_high",
                    vec![MessageArg::Int(maximum), MessageArg::Long(ticks)],
                )
                .with_context(reader));
            }
            return Ok(ArgumentValue::new(i32::try_from(ticks).unwrap_or(i32::MAX)));
        }
        let value = reader.read_float()?;
        let unit = reader.read_unquoted_string();
        let Some(factor) = unit_factor(&unit) else {
            return Err(
                command_error("argument.time.invalid_unit", Vec::new()).with_context(reader)
            );
        };
        #[allow(
            clippy::cast_precision_loss,
            reason = "the unit factors are small exact integers"
        )]
        let ticks = java_round_float(value * factor as f32);
        if ticks < self.minimum {
            return Err(command_error(
                "argument.time.tick_count_too_low",
                vec![MessageArg::Int(self.minimum), MessageArg::Int(ticks)],
            )
            .with_context(reader));
        }
        Ok(ArgumentValue::new(ticks))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        let mut reader = StringReader::new(builder.remaining());
        let read = if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            reader.read_double().is_ok()
        } else {
            reader.read_float().is_ok()
        };
        if !read {
            return Ok(builder.build());
        }
        let mut units = builder.create_offset(builder.start() + reader.cursor());
        suggest_strings(["d", "s", "t", ""], &mut units);
        Ok(units.build())
    }

    fn examples(&self) -> Vec<String> {
        ["0d", "0s", "0t", "0"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        // 26.4 writes flags and the bounds that exist; 26.3 writes one minimum (`i32::MIN`
        // when it has none), so the adapter converts between the two forms.
        let mut properties = Vec::new();
        if self.minimum == i32::MIN {
            properties.push(0);
        } else {
            properties.push(0x01);
            properties.extend_from_slice(&self.minimum.to_be_bytes());
        }
        Some(ArgumentWire::with_properties("minecraft:time", properties))
    }
}

const GAME_MODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];

/// `gamemode` (`GameModeArgument.gameMode()`): exactly `survival`, `creative`, `adventure` or
/// `spectator` (no numbers or abbreviations). The value is a [`GameMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GameModeArgument;

impl ArgumentType<CommandSource> for GameModeArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let name = reader.read_unquoted_string();
        match GameMode::from_name(&name) {
            Some(mode) => Ok(ArgumentValue::new(mode)),
            None => Err(
                command_error("argument.gamemode.invalid", vec![text_arg(name)])
                    .with_context(reader),
            ),
        }
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(GAME_MODES, &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["survival", "creative"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:gamemode"))
    }
}

/// The `SwingAnimationType` names in declaration (wire id) order.
pub const SWING_ANIMATION_NAMES: [&str; 3] = ["none", "whack", "stab"];

/// `swing_animation` (`SwingAnimationArgument.swingAnimationType()`): `none`, `whack` or
/// `stab`. The value is the type's wire id (`SwingAnimationType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SwingAnimationArgument;

impl ArgumentType<CommandSource> for SwingAnimationArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let name = reader.read_unquoted_string();
        match SWING_ANIMATION_NAMES.iter().position(|n| *n == name) {
            Some(kind) => Ok(ArgumentValue::new(i32::try_from(kind).unwrap_or(0))),
            None => Err(
                command_error("argument.swing_animation.invalid", vec![text_arg(name)])
                    .with_context(reader),
            ),
        }
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(SWING_ANIMATION_NAMES, &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["whack", "stab"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:swing_animation"))
    }
}

/// `uuid` (`UuidArgument.uuid()`): the leading run of hex digits and `-` that Java's
/// `UUID.fromString` accepts. The value is a [`Uuid`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UuidArgument;

impl ArgumentType<CommandSource> for UuidArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let units = reader.units();
        let start = reader.cursor();
        let mut end = start;
        while units
            .get(end)
            .is_some_and(|u| matches!(*u, 0x2D | 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66))
        {
            end += 1;
        }
        if end > start {
            let candidate = reader.substring(start, end);
            if let Some((most, least)) = plank_nbt::snbt::java_uuid_from_string(&candidate) {
                reader.set_cursor(end);
                return Ok(ArgumentValue::new(Uuid::from_u64_pair(most, least)));
            }
        }
        Err(command_error("argument.uuid.invalid", Vec::new()).with_context(reader))
    }

    fn examples(&self) -> Vec<String> {
        vec!["dd12be42-52a9-4a91-a8a1-11c01849e498".to_owned()]
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:uuid"))
    }
}

/// `entity_anchor` (`EntityAnchorArgument.anchor()`): `feet` or `eyes`. The value is an
/// [`Anchor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntityAnchorArgument;

impl ArgumentType<CommandSource> for EntityAnchorArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        let name = reader.read_unquoted_string();
        match name.as_str() {
            "feet" => Ok(ArgumentValue::new(Anchor::Feet)),
            "eyes" => Ok(ArgumentValue::new(Anchor::Eyes)),
            _ => {
                reader.set_cursor(start);
                Err(
                    command_error("argument.anchor.invalid", vec![text_arg(name)])
                        .with_context(reader),
                )
            }
        }
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(["feet", "eyes"], &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["eyes", "feet"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:entity_anchor"))
    }
}

/// `swizzle` (`SwizzleArgument.swizzle()`): zero to three of `x`, `y`, `z`, each at most
/// once. The value is the axes string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SwizzleArgument;

impl ArgumentType<CommandSource> for SwizzleArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        // Vanilla reads the axes one character at a time and throws right after the bad
        // one, so the error's context marker points there.
        let mut text = String::new();
        let mut seen = [false; 3];
        while reader.can_read() && reader.peek() != u16::from(b' ') {
            let ch = char::from_u32(u32::from(reader.read())).unwrap_or('\u{FFFD}');
            let axis = match ch {
                'x' => 0,
                'y' => 1,
                'z' => 2,
                _ => {
                    return Err(
                        command_error("arguments.swizzle.invalid", Vec::new()).with_context(reader)
                    );
                }
            };
            if std::mem::replace(&mut seen[axis], true) {
                return Err(
                    command_error("arguments.swizzle.invalid", Vec::new()).with_context(reader)
                );
            }
            text.push(ch);
        }
        Ok(ArgumentValue::new(text))
    }

    fn examples(&self) -> Vec<String> {
        ["xyz", "x"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:swizzle"))
    }
}

/// `template_rotation` (`TemplateRotationArgument`): `none`, `clockwise_90`, `180`,
/// `counterclockwise_90`, as the port's code (0-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TemplateRotationArgument;

impl ArgumentType<CommandSource> for TemplateRotationArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        let name = reader.read_unquoted_string();
        let code: u8 = match name.as_str() {
            "none" => 0,
            "clockwise_90" => 1,
            "180" => 2,
            "counterclockwise_90" => 3,
            _ => {
                reader.set_cursor(start);
                return Err(command_error("argument.enum.invalid", vec![text_arg(name)])
                    .with_context(reader));
            }
        };
        Ok(ArgumentValue::new(code))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(
            ["none", "clockwise_90", "180", "counterclockwise_90"],
            &mut builder,
        );
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["none", "clockwise_90"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:template_rotation"))
    }
}

/// `hex_color` (`HexColorArgument.hexColor()`): three or six hex digits (the
/// three-digit form doubles each digit). The value is the full ARGB int's
/// bits, as vanilla's `ARGB.color(r, g, b)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HexColorArgument;

impl ArgumentType<CommandSource> for HexColorArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let text = reader.read_unquoted_string();
        let invalid = || {
            command_error("argument.hexcolor.invalid", vec![text_arg(text.clone())])
                .with_context(reader)
        };
        let bytes = text.as_bytes();
        let digit = |byte: u8| -> Option<u32> { (byte as char).to_digit(16) };
        let rgb = match bytes.len() {
            3 => {
                let (Some(r), Some(g), Some(b)) =
                    (digit(bytes[0]), digit(bytes[1]), digit(bytes[2]))
                else {
                    return Err(invalid());
                };
                (r * 17) << 16 | (g * 17) << 8 | (b * 17)
            }
            6 => {
                let mut rgb = 0_u32;
                for byte in bytes {
                    rgb = rgb * 16 + digit(*byte).ok_or_else(invalid)?;
                }
                rgb
            }
            _ => return Err(invalid()),
        };
        // `ARGB.color(r, g, b)`: opaque alpha.
        Ok(ArgumentValue::new(rgb | 0xFF00_0000))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(["F00", "FF0000"], &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["F00", "FF0000"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:hex_color"))
    }
}

/// `template_mirror` (`TemplateMirrorArgument`): `none`, `left_right`, `front_back`, as the
/// port's code (0-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TemplateMirrorArgument;

impl ArgumentType<CommandSource> for TemplateMirrorArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        let name = reader.read_unquoted_string();
        let code: u8 = match name.as_str() {
            "none" => 0,
            "left_right" => 1,
            "front_back" => 2,
            _ => {
                reader.set_cursor(start);
                return Err(command_error("argument.enum.invalid", vec![text_arg(name)])
                    .with_context(reader));
            }
        };
        Ok(ArgumentValue::new(code))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(["none", "left_right", "front_back"], &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["none", "left_right"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:template_mirror"))
    }
}

/// `heightmap` (`HeightmapTypeArgument.heightmap()`): `world_surface`, `motion_blocking`,
/// `motion_blocking_no_leaves` or `ocean_floor`. The value is a
/// [`HeightmapKind`](plank_world::HeightmapKind).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HeightmapTypeArgument;

impl HeightmapTypeArgument {
    /// The accepted names and their kinds, in vanilla's order.
    pub const KINDS: [(&'static str, plank_world::HeightmapKind); 4] = [
        ("world_surface", plank_world::HeightmapKind::WorldSurface),
        (
            "motion_blocking",
            plank_world::HeightmapKind::MotionBlocking,
        ),
        (
            "motion_blocking_no_leaves",
            plank_world::HeightmapKind::MotionBlockingNoLeaves,
        ),
        ("ocean_floor", plank_world::HeightmapKind::OceanFloor),
    ];
}

impl ArgumentType<CommandSource> for HeightmapTypeArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        let name = reader.read_unquoted_string();
        if let Some((_, kind)) = Self::KINDS.iter().find(|(accepted, _)| *accepted == name) {
            Ok(ArgumentValue::new(*kind))
        } else {
            reader.set_cursor(start);
            Err(command_error("argument.enum.invalid", vec![text_arg(name)]).with_context(reader))
        }
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(Self::KINDS.iter().map(|(name, _)| *name), &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["world_surface", "motion_blocking"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:heightmap"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::parser_id;
    use super::super::test_support::{failure, key_at, value};
    use super::*;

    /// 26.3 multiplies the float by the int factor and rounds that float; 26.4 multiplies
    /// the double and rounds it to a long.
    #[test]
    fn time_products_match_each_version() {
        for (text, expected) in [
            ("700.001d", 16_800_024),
            ("999.999d", 23_999_976),
            ("12345.6d", 296_294_400),
        ] {
            let time = TimeArgument::time();
            for version in [
                plank_data::GameVersion::V26_3,
                plank_data::GameVersion::V26_4,
            ] {
                assert_eq!(
                    plank_data::game_data::with_version(version, || value::<i32, _>(&time, text)),
                    expected,
                    "{version} {text}"
                );
            }
        }
    }

    /// 26.4 compares the rounded long with the maximum (`i32::MAX` without one) and reports
    /// the unsaturated number; 26.3 saturates into an int.
    #[test]
    fn time_above_the_maximum_is_an_error_in_26_4() {
        let time = TimeArgument::time();
        for text in ["2147483648t", "9223372036854775807t"] {
            let (key, args, _) =
                plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                    failure(&time, text)
                });
            assert_eq!(key, "argument.time.tick_count_too_high", "{text}");
            assert_eq!(args[0], i32::MAX.to_string(), "{text}");
            assert!(
                args[1].parse::<i64>().unwrap() > i64::from(i32::MAX),
                "{text}: the unsaturated number is reported"
            );
        }
        // 26.3 saturates: the float round saturates into an int.
        assert_eq!(
            plank_data::game_data::with_version(
                plank_data::GameVersion::V26_3,
                || value::<i32, _>(&time, "2147483648t")
            ),
            i32::MAX
        );
    }

    /// 26.4 reads the number as a double (26.3 as a float), so no tick is lost above 2^24.
    #[test]
    fn time_keeps_every_tick_in_26_4() {
        let time = TimeArgument::time();
        let parsed = plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            value::<i32, _>(&time, "16777217")
        });
        assert_eq!(parsed, 16_777_217);
    }

    #[test]
    fn time_units_and_rounding() {
        let time = TimeArgument::time();
        assert_eq!(value::<i32, _>(&time, "0"), 0);
        assert_eq!(value::<i32, _>(&time, "1d"), 24_000);
        assert_eq!(value::<i32, _>(&time, "1.5s"), 30);
        assert_eq!(value::<i32, _>(&time, "2t"), 2);
        assert_eq!(value::<i32, _>(&time, "0.5"), 1);
        assert_eq!(value::<i32, _>(&time, ".025s"), 1);
        for example in ArgumentType::<CommandSource>::examples(&time) {
            value::<i32, _>(&time, &example);
        }
        assert_eq!(
            key_at(&time, "1x"),
            ("argument.time.invalid_unit".into(), Some(2))
        );
        assert_eq!(
            failure(&time, "-1"),
            (
                "argument.time.tick_count_too_low".into(),
                vec!["0".into(), "-1".into()],
                Some(2)
            )
        );
        assert_eq!(
            key_at(&time, "x"),
            ("parsing.float.expected".into(), Some(0))
        );
        let any = TimeArgument::with_minimum(i32::MIN);
        assert_eq!(value::<i32, _>(&any, "-1d"), -24_000);
    }

    #[test]
    fn time_wire_writes_the_26_4_bounds() {
        let wire = ArgumentType::<CommandSource>::wire(&TimeArgument::with_minimum(1)).unwrap();
        assert_eq!(wire.parser, "minecraft:time");
        assert_eq!(parser_id(&wire.parser), parser_id("minecraft:time"));
        // 26.4: a flags byte, then the minimum.
        assert_eq!(wire.properties, vec![1, 0, 0, 0, 1]);
        let wire =
            ArgumentType::<CommandSource>::wire(&TimeArgument::with_minimum(i32::MIN)).unwrap();
        assert_eq!(wire.properties, vec![0]);
    }

    #[test]
    fn time_wire_always_writes_the_minimum() {
        use plank_protocol::packets::play::command::{
            ArgumentParser, CommandNode, CommandNodeKind, Commands,
        };
        use plank_protocol::types::VarInt;
        use plank_protocol::version::VersionAdapter;
        use plank_protocol::{State, encode_packet};

        // The 26.3 wire of the node the argument writes: after the version boundary its
        // parser is 43 and 26.3's single minimum is written (i32::MIN when there is none).
        let wire_26_3 = |minimum: i32| -> (i32, Vec<u8>) {
            let wire =
                ArgumentType::<CommandSource>::wire(&TimeArgument::with_minimum(minimum)).unwrap();
            let node = CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "time".into(),
                    parser: ArgumentParser {
                        id: i32::try_from(parser_id(&wire.parser).unwrap()).unwrap(),
                        properties: wire.properties.clone(),
                    },
                    suggestions: None,
                },
                executable: false,
                restricted: false,
                children: Vec::new(),
                redirect: None,
            };
            let tree = Commands {
                nodes: vec![node],
                root_index: VarInt(0),
            };
            let bytes = encode_packet(&tree).unwrap();
            let adapter = VersionAdapter::explicit(
                plank_data::GameVersion::V26_4,
                plank_data::GameVersion::V26_3,
            );
            let translated = adapter.clientbound(State::Play, &bytes).unwrap();
            let (_, body) = plank_protocol::frame::split_packet_id(&translated).unwrap();
            let mut input = body;
            let decoded = Commands::decode_for(plank_data::GameVersion::V26_3, &mut input).unwrap();
            assert!(input.is_empty());
            let CommandNodeKind::Argument { parser, .. } = &decoded.nodes[0].kind else {
                panic!("not an argument");
            };
            (parser.id, parser.properties.clone())
        };
        assert_eq!(wire_26_3(1), (43, vec![0, 0, 0, 1]));
        assert_eq!(wire_26_3(i32::MIN), (43, vec![0x80, 0, 0, 0]));
    }

    #[test]
    fn game_modes_are_exact_names() {
        assert_eq!(
            value::<GameMode, _>(&GameModeArgument, "creative"),
            GameMode::Creative
        );
        assert_eq!(
            failure(&GameModeArgument, "1"),
            (
                "argument.gamemode.invalid".into(),
                vec!["1".into()],
                Some(1)
            )
        );
        assert_eq!(
            failure(&GameModeArgument, "Creative"),
            (
                "argument.gamemode.invalid".into(),
                vec!["Creative".into()],
                Some(8)
            )
        );
        let wire = ArgumentType::<CommandSource>::wire(&GameModeArgument).unwrap();
        assert_eq!(wire.parser, "minecraft:gamemode");
        assert_eq!(parser_id(&wire.parser), parser_id("minecraft:gamemode"));
    }

    #[test]
    fn uuids() {
        let parsed = value::<Uuid, _>(&UuidArgument, "dd12be42-52a9-4a91-a8a1-11c01849e498");
        assert_eq!(parsed.to_string(), "dd12be42-52a9-4a91-a8a1-11c01849e498");
        assert_eq!(
            value::<Uuid, _>(&UuidArgument, "1-2-3-4-5"),
            Uuid::from_u128(0x0000_0001_0002_0003_0004_0000_0000_0005)
        );
        assert_eq!(
            key_at(&UuidArgument, "xyz"),
            ("argument.uuid.invalid".into(), Some(0))
        );
        assert_eq!(
            key_at(&UuidArgument, "1-2-3"),
            ("argument.uuid.invalid".into(), Some(0))
        );
        let wire = ArgumentType::<CommandSource>::wire(&UuidArgument).unwrap();
        assert_eq!(wire.parser, "minecraft:uuid");
        assert_eq!(parser_id(&wire.parser), parser_id("minecraft:uuid"));
    }

    #[test]
    fn anchors() {
        assert_eq!(
            value::<Anchor, _>(&EntityAnchorArgument, "eyes"),
            Anchor::Eyes
        );
        assert_eq!(
            value::<Anchor, _>(&EntityAnchorArgument, "feet"),
            Anchor::Feet
        );
        assert_eq!(
            failure(&EntityAnchorArgument, "head"),
            (
                "argument.anchor.invalid".into(),
                vec!["head".into()],
                Some(0)
            )
        );
        let wire = ArgumentType::<CommandSource>::wire(&EntityAnchorArgument).unwrap();
        assert_eq!(wire.parser, "minecraft:entity_anchor");
        assert_eq!(
            parser_id(&wire.parser),
            parser_id("minecraft:entity_anchor")
        );
    }
}
