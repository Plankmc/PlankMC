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
    let id = plank_protocol::ids::configuration::clientbound::REGISTRY_DATA;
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
    let id = plank_protocol::ids::configuration::clientbound::UPDATE_TAGS;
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
}

/// Decodes the concatenated section data of a chunk packet.
pub fn decode_sections(mut data: &[u8], count: usize) -> Result<Vec<DecodedSection>> {
    use plank_protocol::Decode;
    let mut sections = Vec::with_capacity(count);
    for _ in 0..count {
        let non_air = i16::decode(&mut data)?;
        let fluids = i16::decode(&mut data)?;
        let (block_bits, blocks) = decode_container(&mut data, 4096, true)?;
        let (_, biomes) = decode_container(&mut data, 64, false)?;
        sections.push(DecodedSection {
            non_air,
            fluids,
            blocks,
            biomes,
            block_bits,
        });
    }
    anyhow::ensure!(
        data.is_empty(),
        "{} trailing bytes after sections",
        data.len()
    );
    Ok(sections)
}

fn decode_container(data: &mut &[u8], size: usize, blocks: bool) -> Result<(u8, Vec<u32>)> {
    use plank_protocol::Decode;
    use plank_protocol::types::VarInt;
    let bits = u8::decode(data)?;
    let indirect_max = if blocks { 8 } else { 3 };
    let palette: Option<Vec<u32>> = if bits == 0 {
        let value = u32::try_from(VarInt::decode(data)?.0)?;
        return Ok((0, vec![value; size]));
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
    Ok((bits, values))
}
