//! `particle` (`ParticleArgument.particle()`): a particle type id with an optional SNBT
//! options compound, decoded with the type's codec (the block state, the colour kinds,
//! dust and its transition, the spell kinds, an item template, a trail, a vibration
//! destination, a sculk charge roll, a shriek delay, the geyser kinds and — in 26.4 —
//! the water current's radius and the bubble column's pop chance). Unknown types are
//! `particle.notFound`; bad options are `particle.invalidOptions` with the codec's
//! message. The value is a protocol [`ParticleOptions`].

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};
use plank_nbt::{Compound, Tag};
use plank_protocol::packets::play::particles::{
    ParticleOptions, TrailParticle, VibrationParticle, particle_type,
};
use plank_protocol::types::VarInt;
use plank_types::{Identifier, Vec3};

use plank_items::codec::Codec as _;

use super::resource::read_identifier;
use super::suggest::suggest_resources;
use super::{command_error, text_arg};
use crate::game::commands::CommandSource;

const REGISTRY: &str = "minecraft:particle_type";

/// `ParticleArgument.particle()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParticleArgument;

impl ParticleArgument {
    fn invalid(_reader: &StringReader, message: String) -> CommandSyntaxError {
        // Vanilla's `getOrThrow` exception carries no reader context, so the feedback
        // has no "here" suffix.
        command_error("particle.invalidOptions", vec![text_arg(message)])
    }
}

impl ArgumentType<CommandSource> for ParticleArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let id = read_identifier(reader)?;
        let name = id.to_string();
        if !plank_data::registry::own_name_in_version(REGISTRY, &name) {
            return Err(
                command_error("particle.notFound", vec![text_arg(name)]).with_context(reader)
            );
        }
        let options = if reader.can_read() && reader.peek() == u16::from(b'{') {
            super::nbt_path::read_compound(reader)?
        } else {
            Compound::new()
        };
        let particle = decode(&name, &options, reader)?;
        Ok(ArgumentValue::new(particle))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        if let Some(entries) = super::resource::registry_entries(REGISTRY) {
            suggest_resources(entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["foo", "foo:bar", "particle{foo:bar}"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:particle"))
    }
}

/// Decodes the options compound for the type `name` (known to the running version).
#[allow(clippy::too_many_lines, reason = "one arm per particle option kind")]
fn decode(
    name: &str,
    options: &Compound,
    reader: &StringReader,
) -> Result<ParticleOptions, CommandSyntaxError> {
    // 26.3's `item_snowball` is a simple type there (canonically the item particle,
    // per the translation legacy decision); by name it stays itself.
    if name == "minecraft:item_snowball" {
        return Ok(ParticleOptions::Named(name.to_owned()));
    }
    let Some(canonical) =
        plank_data::registry::id_in_version(REGISTRY, name).and_then(|id| i32::try_from(id).ok())
    else {
        return Ok(ParticleOptions::Named(name.to_owned()));
    };
    let invalid = |message: String| ParticleArgument::invalid(reader, message);
    let required = |field: &str| -> Result<Tag, CommandSyntaxError> {
        options.get(field).cloned().ok_or_else(|| {
            invalid(format!(
                "No key {field} in MapLike[{}]",
                render_compound(options)
            ))
        })
    };
    match canonical {
        id if particle_type::SIMPLE.contains(&id) => Ok(ParticleOptions::Simple(id)),
        particle_type::CURRENT_DOWN
            if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) =>
        {
            let radius = non_negative_float(&required("radius")?, options, reader)?;
            Ok(ParticleOptions::CurrentDown(radius))
        }
        particle_type::BUBBLE_COLUMN_UP
            if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) =>
        {
            let pop = match options.get("pop_chance") {
                Some(tag) => {
                    let value = as_float(tag).ok_or_else(|| invalid(type_message(tag, "float")))?;
                    if !(0.0..=1.0).contains(&value) {
                        return Err(invalid(format!(
                            "Value must be within range [0;1]: {}",
                            plank_brigadier::java::format_float(value)
                        )));
                    }
                    value
                }
                None => 0.0,
            };
            Ok(ParticleOptions::BubbleColumnUp(pop))
        }
        particle_type::BLOCK => {
            let state = block_state(&required("block_state")?, options, reader)?;
            Ok(ParticleOptions::Block(state))
        }
        id if particle_type::BLOCK_STATES.contains(&id) => {
            let state = block_state(&required("block_state")?, options, reader)?;
            Ok(ParticleOptions::BlockParticle { type_id: id, state })
        }
        particle_type::DRAGON_BREATH => {
            let power = match options.get("power") {
                Some(tag) => as_float(tag).ok_or_else(|| invalid(type_message(tag, "float")))?,
                None => 1.0,
            };
            Ok(ParticleOptions::Power(canonical, power))
        }
        particle_type::DUST => Ok(ParticleOptions::Dust {
            color: rgb_color(&required("color")?, options, reader)?,
            scale: float_field(&required("scale")?, options, reader)?,
        }),
        particle_type::DUST_COLOR_TRANSITION => Ok(ParticleOptions::DustColorTransition {
            from: rgb_color(&required("from_color")?, options, reader)?,
            to: rgb_color(&required("to_color")?, options, reader)?,
            scale: float_field(&required("scale")?, options, reader)?,
        }),
        id @ (particle_type::EFFECT | particle_type::INSTANT_EFFECT) => {
            let color = match options.get("color") {
                Some(tag) => rgb_color(tag, options, reader)?,
                None => -1,
            };
            let power = match options.get("power") {
                Some(tag) => as_float(tag).ok_or_else(|| invalid(type_message(tag, "float")))?,
                None => 1.0,
            };
            Ok(ParticleOptions::Spell {
                type_id: id,
                color,
                power,
            })
        }
        particle_type::ENTITY_EFFECT => Ok(ParticleOptions::EntityEffect(argb_color(
            &required("color")?,
            options,
            reader,
        )?)),
        id @ (particle_type::TINTED_LEAVES | particle_type::FLASH) => {
            Ok(ParticleOptions::Colored {
                type_id: id,
                argb: argb_color(&required("color")?, options, reader)?,
            })
        }
        particle_type::ITEM => {
            let tag = required("item")?;
            let template = plank_items::ItemStackTemplate::decode(&plank_items::ops::NbtOps, &tag)
                .map_err(|e| invalid(format!("{e}")))?;
            Ok(ParticleOptions::Item(encode_template(&template)))
        }
        particle_type::VIBRATION => {
            let destination = position_source(&required("destination")?, options, reader)?;
            let arrival_tag = required("arrival_in_ticks")?;
            let arrival =
                as_i32(&arrival_tag).ok_or_else(|| invalid(type_message(&arrival_tag, "int")))?;
            Ok(ParticleOptions::Vibration(VibrationParticle {
                destination,
                arrival_ticks: VarInt(arrival),
            }))
        }
        particle_type::TRAIL => Ok(ParticleOptions::Trail(TrailParticle {
            target: vec3_field(&required("target")?, options, reader)?,
            color: rgb_color(&required("color")?, options, reader)?,
            duration: VarInt(positive_i32(&required("duration")?, options, reader)?),
        })),
        particle_type::SCULK_CHARGE => Ok(ParticleOptions::SculkCharge(float_field(
            &required("roll")?,
            options,
            reader,
        )?)),
        particle_type::SHRIEK => {
            let delay_tag = required("delay")?;
            Ok(ParticleOptions::Shriek(VarInt(
                as_i32(&delay_tag).ok_or_else(|| invalid(type_message(&delay_tag, "int")))?,
            )))
        }
        id @ (particle_type::GEYSER | particle_type::GEYSER_PLUME) => Ok(ParticleOptions::Geyser {
            type_id: id,
            water_blocks: positive_i32(&required("water_blocks")?, options, reader)?,
        }),
        id @ (particle_type::GEYSER_BASE | particle_type::GEYSER_POOF) => {
            Ok(ParticleOptions::GeyserBase {
                type_id: id,
                water_blocks: positive_i32(&required("water_blocks")?, options, reader)?,
                burst_impulse_base: float_field(&required("burst_impulse_base")?, options, reader)?,
            })
        }
        _ => Ok(ParticleOptions::Simple(canonical)),
    }
}

fn encode_template(
    template: &plank_items::ItemStackTemplate,
) -> plank_protocol::types::EncodedStackTemplate {
    use plank_items::wire::{Wire as _, Writer};
    let mut out = Vec::new();
    match template.write(&mut Writer::new(&mut out)) {
        Ok(()) => plank_protocol::types::EncodedStackTemplate::from_wire(out),
        Err(_) => plank_protocol::types::EncodedStackTemplate::bare(
            i32::from(template.item.raw()),
            template.count,
        ),
    }
}

/// A required float field (`Codec.FLOAT`).
fn float_field(
    tag: &Tag,
    _options: &Compound,
    reader: &StringReader,
) -> Result<f32, CommandSyntaxError> {
    as_float(tag).ok_or_else(|| ParticleArgument::invalid(reader, type_message(tag, "float")))
}

/// A required non-negative float (`ExtraCodecs.NON_NEGATIVE_FLOAT`).
fn non_negative_float(
    tag: &Tag,
    options: &Compound,
    reader: &StringReader,
) -> Result<f32, CommandSyntaxError> {
    let value = float_field(tag, options, reader)?;
    if value < 0.0 {
        return Err(ParticleArgument::invalid(
            reader,
            format!(
                "Value must be non-negative: {}",
                plank_brigadier::java::format_float(value)
            ),
        ));
    }
    Ok(value)
}

/// A required positive int (`ExtraCodecs.POSITIVE_INT`).
fn positive_i32(
    tag: &Tag,
    _options: &Compound,
    reader: &StringReader,
) -> Result<i32, CommandSyntaxError> {
    let value =
        as_i32(tag).ok_or_else(|| ParticleArgument::invalid(reader, type_message(tag, "int")))?;
    if value <= 0 {
        return Err(ParticleArgument::invalid(
            reader,
            format!("Value must be positive: {value}"),
        ));
    }
    Ok(value)
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "DFU numeric coercion"
)]
fn as_float(tag: &Tag) -> Option<f32> {
    match tag {
        Tag::Byte(v) => Some(f32::from(*v)),
        Tag::Short(v) => Some(f32::from(*v)),
        Tag::Int(v) => Some(*v as f32),
        Tag::Long(v) => Some(*v as f32),
        Tag::Float(v) => Some(*v),
        Tag::Double(v) => Some(*v as f32),
        _ => None,
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "DFU numeric coercion, range-checked"
)]
fn as_i32(tag: &Tag) -> Option<i32> {
    match tag {
        Tag::Byte(v) => Some(i32::from(*v)),
        Tag::Short(v) => Some(i32::from(*v)),
        Tag::Int(v) => Some(*v),
        Tag::Long(v) => i32::try_from(*v).ok(),
        Tag::Float(v) if v.fract() == 0.0 && *v >= i32::MIN as f32 && *v <= i32::MAX as f32 => {
            Some(*v as i32)
        }
        Tag::Double(v)
            if v.fract() == 0.0 && *v >= f64::from(i32::MIN) && *v <= f64::from(i32::MAX) =>
        {
            Some(*v as i32)
        }
        _ => None,
    }
}

fn type_message(tag: &Tag, _expected: &str) -> String {
    // DFU's wrong-type wording depends on the codec; a close rendering of the tag is
    // kept (the differential pins the cases it drives).
    format!("Not a number: {}", render_tag(tag))
}

/// `ExtraCodecs.RGB_COLOR_CODEC`: an int, or a list of three floats.
fn rgb_color(
    tag: &Tag,
    _options: &Compound,
    reader: &StringReader,
) -> Result<i32, CommandSyntaxError> {
    match tag {
        Tag::Int(v) => Ok(*v),
        Tag::List(parts) if parts.len() == 3 => {
            let channel = |tag: &Tag| as_float(tag).filter(|v| v.is_finite());
            let (Some(r), Some(g), Some(b)) = (
                parts.first().and_then(channel),
                parts.get(1).and_then(channel),
                parts.get(2).and_then(channel),
            ) else {
                return Err(ParticleArgument::invalid(
                    reader,
                    type_message(tag, "rgb color"),
                ));
            };
            Ok(color_from_floats(1.0, r, g, b))
        }
        _ => Err(ParticleArgument::invalid(
            reader,
            type_message(tag, "rgb color"),
        )),
    }
}

/// `ExtraCodecs.ARGB_COLOR_CODEC`: an int, or a list of four floats (r, g, b, a).
fn argb_color(
    tag: &Tag,
    _options: &Compound,
    reader: &StringReader,
) -> Result<u32, CommandSyntaxError> {
    match tag {
        Tag::Int(v) => Ok(v.cast_unsigned()),
        Tag::List(parts) if parts.len() == 4 => {
            let channel = |tag: &Tag| as_float(tag).filter(|v| v.is_finite());
            let (Some(r), Some(g), Some(b), Some(a)) = (
                parts.first().and_then(channel),
                parts.get(1).and_then(channel),
                parts.get(2).and_then(channel),
                parts.get(3).and_then(channel),
            ) else {
                return Err(ParticleArgument::invalid(
                    reader,
                    type_message(tag, "argb color"),
                ));
            };
            Ok(color_from_floats(a, r, g, b).cast_unsigned())
        }
        _ => Err(ParticleArgument::invalid(
            reader,
            type_message(tag, "argb color"),
        )),
    }
}

/// `ARGB.colorFromFloat`: each channel truncated from `value * 255`, clamped.
fn color_from_floats(alpha: f32, r: f32, g: f32, b: f32) -> i32 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (int) cast of a scaled channel"
    )]
    let channel = |v: f32| (v * 255.0) as i32;
    // Java's ARGB.color clamps each channel into a byte.
    let byte = |v: i32| v.clamp(0, 255) & 0xFF;
    byte(channel(alpha)) << 24 | byte(channel(r)) << 16 | byte(channel(g)) << 8 | byte(channel(b))
}

/// `Vec3.CODEC`: a list of three numbers.
fn vec3_field(
    tag: &Tag,
    _options: &Compound,
    reader: &StringReader,
) -> Result<Vec3, CommandSyntaxError> {
    let invalid = || ParticleArgument::invalid(reader, type_message(tag, "Vec3"));
    let Tag::List(parts) = tag else {
        return Err(invalid());
    };
    if parts.len() != 3 {
        return Err(invalid());
    }
    let mut coords = [0.0f64; 3];
    for (i, part) in parts.iter().enumerate() {
        coords[i] = match part {
            Tag::Byte(v) => f64::from(*v),
            Tag::Short(v) => f64::from(*v),
            Tag::Int(v) => f64::from(*v),
            #[allow(clippy::cast_precision_loss, reason = "a block position fits")]
            Tag::Long(v) => *v as f64,
            Tag::Float(v) => f64::from(*v),
            Tag::Double(v) => *v,
            _ => return Err(invalid()),
        };
    }
    Ok(Vec3::new(coords[0], coords[1], coords[2]))
}

/// `BlockParticleOption`'s block state: a block name (its default state) or a
/// `{Name, Properties}` compound.
fn block_state(
    tag: &Tag,
    options: &Compound,
    reader: &StringReader,
) -> Result<VarInt, CommandSyntaxError> {
    let invalid = |message: String| ParticleArgument::invalid(reader, message);
    let name = |raw: &str| -> String {
        if raw.contains(':') {
            raw.to_owned()
        } else {
            format!("minecraft:{raw}")
        }
    };
    match tag {
        Tag::String(raw) => plank_data::blocks::default_state(&name(raw))
            .map(|state| VarInt(i32::from(state)))
            .ok_or_else(|| invalid(format!("Unknown block state: {raw}"))),
        Tag::Compound(compound) => {
            let Some(Tag::String(raw)) = compound.get("Name") else {
                return Err(invalid(format!(
                    "No key Name in MapLike[{}]",
                    render_compound(compound)
                )));
            };
            let raw = raw.clone();
            let Some(block) = plank_data::blocks::block(&name(&raw)) else {
                return Err(invalid(format!("Unknown block state: {raw}")));
            };
            let mut overrides: Vec<(String, String)> = Vec::new();
            if let Some(properties) = compound.get("Properties") {
                let Tag::Compound(properties) = properties else {
                    return Err(invalid(type_message(properties, "compound")));
                };
                for (key, value) in properties.iter() {
                    let Tag::String(value) = value else {
                        return Err(invalid(type_message(value, "string")));
                    };
                    overrides.push((key.to_owned(), value.clone()));
                }
            }
            let _ = options;
            let refs: Vec<(&str, &str)> = overrides
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            block
                .state_with(&refs)
                .map(|state| VarInt(i32::from(state)))
                .ok_or_else(|| invalid(format!("Unknown block state: {raw}")))
        }
        other => Err(invalid(type_message(other, "block state"))),
    }
}

/// `VibrationParticleOption`'s destination (entity sources are refused by its codec).
#[allow(
    clippy::cast_possible_truncation,
    reason = "a block position from integral tags"
)]
fn position_source(
    tag: &Tag,
    _options: &Compound,
    reader: &StringReader,
) -> Result<plank_protocol::packets::play::particles::PositionSource, CommandSyntaxError> {
    use plank_protocol::packets::play::particles::PositionSource;
    let invalid = |message: String| ParticleArgument::invalid(reader, message);
    let Tag::Compound(compound) = tag else {
        return Err(invalid(type_message(tag, "position source")));
    };
    let Some(Tag::String(kind)) = compound.get("type") else {
        return Err(invalid(format!(
            "No key type in MapLike[{}]",
            render_compound(compound)
        )));
    };
    match kind.as_str() {
        "minecraft:block" => {
            let Some(pos_tag) = compound.get("pos") else {
                return Err(invalid(format!(
                    "No key pos in MapLike[{}]",
                    render_compound(compound)
                )));
            };
            let pos = vec3_field(pos_tag, compound, reader)
                .map_err(|_| invalid(type_message(pos_tag, "block position")))?;
            let block_pos = plank_types::BlockPos::new(pos.x as i32, pos.y as i32, pos.z as i32);
            Ok(PositionSource::Block(block_pos.pack()))
        }
        "minecraft:entity" => Err(invalid(
            "Entity position sources are not allowed".to_owned(),
        )),
        other => Err(invalid(format!("Unknown position source type: {other}"))),
    }
}

/// A compact SNBT-ish rendering of a compound, for DFU-style error messages.
fn render_compound(compound: &Compound) -> String {
    let mut entries: Vec<(&str, &Tag)> = compound.iter().collect();
    entries.sort_by_key(|(k, _)| *k);
    let parts: Vec<String> = entries
        .iter()
        .map(|(k, v)| format!("{k}:{}", render_tag(v)))
        .collect();
    format!("{{{}}}", parts.join(","))
}

fn render_tag(tag: &Tag) -> String {
    match tag {
        Tag::String(s) => format!("\"{s}\""),
        Tag::Byte(v) => format!("{v}b"),
        Tag::Short(v) => format!("{v}s"),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => format!("{v}L"),
        Tag::Float(v) => format!("{}f", plank_brigadier::java::format_float(*v)),
        Tag::Double(v) => plank_brigadier::java::format_double(*v),
        Tag::List(items) => {
            let parts: Vec<String> = items.iter().map(render_tag).collect();
            format!("[{}]", parts.join(","))
        }
        Tag::Compound(compound) => render_compound(compound),
        Tag::ByteArray(items) => format!(
            "[B;{}]",
            items
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::IntArray(items) => format!(
            "[I;{}]",
            items
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::LongArray(items) => format!(
            "[L;{}]",
            items
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{failure, value};
    use super::*;

    fn parse(input: &str) -> ParticleOptions {
        value::<ParticleOptions, _>(&ParticleArgument, input)
    }

    #[test]
    fn simple_and_block_particles() {
        assert_eq!(parse("minecraft:smoke"), ParticleOptions::Simple(72));
        assert_eq!(parse("smoke"), ParticleOptions::Simple(72));
        assert_eq!(
            parse("minecraft:block{block_state:\"minecraft:stone\"}"),
            ParticleOptions::Block(VarInt(1))
        );
        assert_eq!(
            parse("minecraft:falling_dust{block_state:{Name:\"minecraft:dirt\"}}"),
            ParticleOptions::BlockParticle {
                type_id: 37,
                state: VarInt(i32::from(
                    plank_data::blocks::default_state("minecraft:dirt").unwrap()
                )),
            }
        );
    }

    #[test]
    fn coloured_particles() {
        assert_eq!(
            parse("minecraft:dust{color:65280,scale:2.0}"),
            ParticleOptions::Dust {
                color: 65280,
                scale: 2.0
            }
        );
        assert_eq!(
            parse("minecraft:dust{color:[1.0,0.5,0.0],scale:1}"),
            ParticleOptions::Dust {
                color: 0xFFFF_7F00u32.cast_signed(),
                scale: 1.0
            }
        );
        assert_eq!(
            parse("minecraft:dust_color_transition{from_color:0,to_color:16_711_680,scale:0.5}"),
            ParticleOptions::DustColorTransition {
                from: 0,
                to: 16_711_680,
                scale: 0.5
            }
        );
        assert_eq!(
            parse("minecraft:entity_effect{color:-16711936}"),
            ParticleOptions::EntityEffect(0xFF00_FF00)
        );
        assert_eq!(
            parse("minecraft:effect{color:255}"),
            ParticleOptions::Spell {
                type_id: 23,
                color: 255,
                power: 1.0
            }
        );
        assert_eq!(
            parse("minecraft:instant_effect{}"),
            ParticleOptions::Spell {
                type_id: 57,
                color: -1,
                power: 1.0
            }
        );
        assert_eq!(
            parse("minecraft:dragon_breath{}"),
            ParticleOptions::Power(15, 1.0)
        );
    }

    #[test]
    fn structured_particles() {
        assert_eq!(
            parse("minecraft:trail{target:[1.0,2.0,3.0],color:255,duration:5}"),
            ParticleOptions::Trail(TrailParticle {
                target: Vec3::new(1.0, 2.0, 3.0),
                color: 255,
                duration: VarInt(5),
            })
        );
        assert_eq!(
            parse("minecraft:sculk_charge{roll:0.25}"),
            ParticleOptions::SculkCharge(0.25)
        );
        assert_eq!(
            parse("minecraft:shriek{delay:3}"),
            ParticleOptions::Shriek(VarInt(3))
        );
        assert_eq!(
            parse("minecraft:geyser{water_blocks:4}"),
            ParticleOptions::Geyser {
                type_id: 7,
                water_blocks: 4
            }
        );
        assert_eq!(
            parse("minecraft:geyser_base{water_blocks:4,burst_impulse_base:1.5}"),
            ParticleOptions::GeyserBase {
                type_id: 8,
                water_blocks: 4,
                burst_impulse_base: 1.5
            }
        );
        assert_eq!(
            parse(
                "minecraft:vibration{destination:{type:\"minecraft:block\",pos:[1,2,3]},arrival_in_ticks:9}"
            ),
            ParticleOptions::Vibration(VibrationParticle {
                destination: plank_protocol::packets::play::particles::PositionSource::Block(
                    plank_types::BlockPos::new(1, 2, 3).pack()
                ),
                arrival_ticks: VarInt(9),
            })
        );
        let item = parse("minecraft:item{item:\"minecraft:stone\"}");
        assert_eq!(item.type_id(), 58);
        let rich = parse("minecraft:item{item:{id:\"minecraft:apple\",count:3}}");
        assert_eq!(rich.type_id(), 58);
    }

    #[test]
    fn failures_carry_the_official_keys() {
        let (key, args, _) = failure(&ParticleArgument, "minecraft:nope");
        assert_eq!(key, "particle.notFound");
        assert_eq!(args, ["minecraft:nope"]);
        let (key, _, _) = failure(&ParticleArgument, "minecraft:dust{scale:2}");
        assert_eq!(key, "particle.invalidOptions");
        // Unknown option keys are ignored, like DFU record codecs.
        assert_eq!(
            parse("minecraft:dust{color:1,scale:1,extra:2}"),
            ParticleOptions::Dust {
                color: 1,
                scale: 1.0
            }
        );
        let (key, _, _) = failure(&ParticleArgument, "minecraft:geyser{water_blocks:0}");
        assert_eq!(key, "particle.invalidOptions");
        let (key, args, _) = failure(
            &ParticleArgument,
            "minecraft:vibration{destination:{type:\"minecraft:entity\",entity:\"00000000-0000-0000-0000-000000000000\"},arrival_in_ticks:1}",
        );
        assert_eq!(key, "particle.invalidOptions");
        assert_eq!(args, ["Entity position sources are not allowed"]);
    }

    /// The version-only names: `freezing` is 26.4-only, `item_snowball` 26.3-only.
    #[test]
    fn version_only_names() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                if version == plank_data::GameVersion::V26_3 {
                    assert_eq!(
                        failure(&ParticleArgument, "minecraft:freezing").0,
                        "particle.notFound",
                        "{version}"
                    );
                    assert_eq!(
                        parse("minecraft:item_snowball"),
                        ParticleOptions::Named("minecraft:item_snowball".to_owned()),
                        "{version}"
                    );
                } else {
                    assert_eq!(
                        parse("minecraft:freezing"),
                        ParticleOptions::Simple(31),
                        "{version}"
                    );
                    assert_eq!(
                        failure(&ParticleArgument, "minecraft:item_snowball").0,
                        "particle.notFound",
                        "{version}"
                    );
                }
            });
        }
    }

    /// 26.4's `current_down` radius and bubble pop chance; 26.3 reads them as simple.
    #[test]
    fn current_down_per_version() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert_eq!(
                parse("minecraft:current_down{radius:0.5}"),
                ParticleOptions::CurrentDown(0.5)
            );
            assert_eq!(
                parse("minecraft:bubble_column_up{}"),
                ParticleOptions::BubbleColumnUp(0.0)
            );
            assert_eq!(
                parse("minecraft:bubble_column_up{pop_chance:0.5}"),
                ParticleOptions::BubbleColumnUp(0.5)
            );
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            assert_eq!(parse("minecraft:current_down"), ParticleOptions::Simple(83));
        });
    }
}
