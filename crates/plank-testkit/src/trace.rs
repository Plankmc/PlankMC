//! Normalising and comparing traces.

use std::collections::BTreeMap;

use anyhow::Result;
use plank_protocol::State;
use plank_protocol::packets::configuration::{RegistryData, UpdateTags};

use crate::client::{Captured, JoinTrace, decode};

/// Packet names received in `state`, in order, with consecutive duplicates collapsed into
/// `name xN` so that traces of different lengths (e.g. chunk counts) stay comparable.
pub fn packet_names(trace: &JoinTrace, state: State) -> Vec<String> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for packet in trace.in_state(state) {
        match out.last_mut() {
            Some((name, count)) if name == packet.name() => *count += 1,
            _ => out.push((packet.name().to_owned(), 1)),
        }
    }
    out.into_iter()
        .map(|(name, count)| {
            if count == 1 {
                name
            } else {
                format!("{name} x{count}")
            }
        })
        .collect()
}

/// Registry data packets keyed by registry name.
pub fn registries(trace: &JoinTrace) -> Result<BTreeMap<String, RegistryData>> {
    let id = plank_protocol::ids_26_3::configuration::clientbound::REGISTRY_DATA;
    trace
        .in_state(State::Configuration)
        .filter(|p| p.id == id)
        .map(|p| {
            let data: RegistryData = decode(p)?;
            Ok((data.registry.to_string(), data))
        })
        .collect()
}

/// Update Tags as `registry -> tag -> sorted ids` (wire order of maps is hash order, so it is
/// not compared).
pub fn tags(trace: &JoinTrace) -> Result<BTreeMap<String, BTreeMap<String, Vec<i32>>>> {
    let id = plank_protocol::ids_26_3::configuration::clientbound::UPDATE_TAGS;
    let Some(packet) = trace.first(State::Configuration, id) else {
        return Ok(BTreeMap::new());
    };
    let tags: UpdateTags = decode(packet)?;
    Ok(tags
        .registries
        .into_iter()
        .map(|r| {
            let map = r
                .tags
                .into_iter()
                .map(|t| {
                    let mut ids: Vec<i32> = t.entries.into_iter().map(|v| v.0).collect();
                    ids.sort_unstable();
                    (t.name.to_string(), ids)
                })
                .collect();
            (r.registry.to_string(), map)
        })
        .collect())
}

/// The first captured packet with this id in `state`.
pub fn find(trace: &JoinTrace, state: State, id: i32) -> Option<&Captured> {
    trace.first(state, id)
}

/// A chunk section decoded into plain values, independent of palette choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedSection {
    /// Non-air block count as sent.
    pub non_air: i16,
    /// Fluid count as sent.
    pub fluids: i16,
    /// 4096 block state ids.
    pub blocks: Vec<u32>,
    /// 64 biome ids.
    pub biomes: Vec<u32>,
    /// Bits per entry of the block container as sent.
    pub block_bits: u8,
    /// Bits per entry of the biome container as sent.
    pub biome_bits: u8,
    /// Entries of the block container's indirect palette as sent (0 for a single value or
    /// the direct palette).
    pub block_palette: usize,
    /// Entries of the biome container's indirect palette as sent (0 for a single value or
    /// the direct palette).
    pub biome_palette: usize,
}

/// Decodes the concatenated section data of a chunk packet.
///
/// Values are unpacked with the bit width as sent; callers that need the client's view check
/// [`DecodedSection::block_bits`] / [`DecodedSection::biome_bits`] against the widths the
/// vanilla client accepts unchanged.
pub fn decode_sections(mut data: &[u8], count: usize) -> Result<Vec<DecodedSection>> {
    use plank_protocol::Decode;
    let mut sections = Vec::with_capacity(count);
    for _ in 0..count {
        let non_air = i16::decode(&mut data)?;
        let fluids = i16::decode(&mut data)?;
        let blocks = decode_container(&mut data, 4096, true)?;
        let biomes = decode_container(&mut data, 64, false)?;
        sections.push(DecodedSection {
            non_air,
            fluids,
            blocks: blocks.values,
            biomes: biomes.values,
            block_bits: blocks.bits,
            biome_bits: biomes.bits,
            block_palette: blocks.palette,
            biome_palette: biomes.palette,
        });
    }
    anyhow::ensure!(
        data.is_empty(),
        "{} trailing bytes after sections",
        data.len()
    );
    Ok(sections)
}

/// One decoded paletted container.
struct Container {
    bits: u8,
    palette: usize,
    values: Vec<u32>,
}

fn decode_container(data: &mut &[u8], size: usize, blocks: bool) -> Result<Container> {
    use plank_protocol::Decode;
    use plank_protocol::types::VarInt;
    let bits = u8::decode(data)?;
    let indirect_max = if blocks { 8 } else { 3 };
    let palette: Option<Vec<u32>> = if bits == 0 {
        let value = u32::try_from(VarInt::decode(data)?.0)?;
        return Ok(Container {
            bits: 0,
            palette: 0,
            values: vec![value; size],
        });
    } else if bits <= indirect_max {
        let len = usize::try_from(VarInt::decode(data)?.0)?;
        let mut palette = Vec::with_capacity(len);
        for _ in 0..len {
            palette.push(u32::try_from(VarInt::decode(data)?.0)?);
        }
        Some(palette)
    } else {
        None
    };
    let per_word = 64 / usize::from(bits);
    let words = size.div_ceil(per_word);
    let mut values = Vec::with_capacity(size);
    let mut raw = Vec::with_capacity(words);
    for _ in 0..words {
        raw.push(u64::decode(data)?);
    }
    let mask = (1u64 << bits) - 1;
    for i in 0..size {
        let word = raw[i / per_word];
        let shift = (i % per_word) * usize::from(bits);
        let value = u32::try_from((word >> shift) & mask)?;
        values.push(match &palette {
            Some(p) => *p
                .get(value as usize)
                .ok_or_else(|| anyhow::anyhow!("palette index {value} out of range"))?,
            None => value,
        });
    }
    Ok(Container {
        bits,
        palette: palette.as_ref().map_or(0, Vec::len),
        values,
    })
}

/// Checks that `expected` (e.g. Paper's registry entry NBT, produced by vanilla's network
/// codecs) is contained in `actual` (Plank's NBT, converted from the data generator's JSON).
///
/// Numbers compare by value (Paper writes `Float`/`Byte`/`Int` where Plank writes
/// `Double`/`Int`); `actual` may have extra compound keys (fields the network codec drops and
/// the client ignores); numeric arrays match lists of the same numbers. Returns the paths of
/// every mismatch.
pub fn nbt_contained(expected: &plank_nbt::Tag, actual: &plank_nbt::Tag) -> Vec<String> {
    let mut problems = Vec::new();
    contained(expected, actual, "$", &mut problems);
    problems
}

fn as_number(tag: &plank_nbt::Tag) -> Option<f64> {
    use plank_nbt::Tag;
    #[allow(clippy::cast_precision_loss)]
    Some(match tag {
        Tag::Byte(v) => f64::from(*v),
        Tag::Short(v) => f64::from(*v),
        Tag::Int(v) => f64::from(*v),
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f64::from(*v),
        Tag::Double(v) => *v,
        _ => return None,
    })
}

fn as_list(tag: &plank_nbt::Tag) -> Option<Vec<plank_nbt::Tag>> {
    use plank_nbt::Tag;
    Some(match tag {
        Tag::List(items) => items.clone(),
        Tag::ByteArray(v) => v.iter().map(|&b| Tag::Byte(b)).collect(),
        Tag::IntArray(v) => v.iter().map(|&i| Tag::Int(i)).collect(),
        Tag::LongArray(v) => v.iter().map(|&l| Tag::Long(l)).collect(),
        _ => return None,
    })
}

fn contained(
    expected: &plank_nbt::Tag,
    actual: &plank_nbt::Tag,
    path: &str,
    out: &mut Vec<String>,
) {
    use plank_nbt::Tag;
    if let (Some(a), Some(b)) = (as_number(expected), as_number(actual)) {
        let tolerance = 1e-6 * a.abs().max(1.0);
        if (a - b).abs() > tolerance {
            out.push(format!("{path}: {a} != {b}"));
        }
        return;
    }
    if let (Some(a), Some(b)) = (as_list(expected), as_list(actual)) {
        if a.len() == b.len() {
            for (i, (x, y)) in a.iter().zip(&b).enumerate() {
                contained(x, y, &format!("{path}[{i}]"), out);
            }
        } else {
            out.push(format!("{path}: list length {} != {}", a.len(), b.len()));
        }
        return;
    }
    match (expected, actual) {
        (Tag::String(a), Tag::String(b)) if a == b => {}
        (Tag::Compound(a), Tag::Compound(b)) => {
            for (key, value) in a.iter() {
                match b.get(key) {
                    Some(other) => contained(value, other, &format!("{path}.{key}"), out),
                    None => out.push(format!("{path}.{key}: missing")),
                }
            }
        }
        _ => out.push(format!("{path}: {expected:?} != {actual:?}")),
    }
}
