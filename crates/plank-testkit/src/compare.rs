//! Chunk, login and position comparison between Paper and Plank captures (M3 design §5,
//! §7.1 comparison policy, §7.4 "Comparison helpers").
//!
//! * [`ChunkView`] / [`chunk_views`] / [`diff_chunk`]: a chunk packet as the comparison
//!   policy sees it. Heightmaps are a map keyed by kind (Paper writes them in Java hash
//!   order, R40), sections are kept as raw bytes (compared byte for byte) and decoded (to say
//!   *what* differs), light is the wire `LightData` (compared byte for byte), and block
//!   entities are a map keyed by `(packed_xz, y)` whose NBT is compared as maps with exact
//!   tag types.
//! * [`login_eq`]: the fixed field list of the play `login` packet; `entity_id` is excluded.
//! * [`first_position_eq`]: the first `player_position` on x, y, z, yaw and pitch only.
//!
//! Every diff function returns human-readable lines (empty means equal), so a failing
//! differential test prints every difference at once instead of stopping at the first.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use plank_nbt::Tag;
use plank_protocol::State;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{LevelChunkWithLight, LightData, Login, PlayerPosition};
use plank_protocol::types::BitSet;

use crate::client::{Captured, JoinTrace, decode};
use crate::trace::{DecodedSection, decode_sections};

/// Sections in an overworld chunk packet (y −64..320, 24 sections of 16 blocks).
pub const OVERWORLD_SECTIONS: usize = 24;

/// A block entity of a chunk packet, without its position (the position is the map key).
#[derive(Debug, Clone, PartialEq)]
pub struct BlockEntityView {
    /// Block entity type network id.
    pub kind: i32,
    /// The update tag as sent (`None` for an empty tag).
    pub data: Option<Tag>,
}

/// A `level_chunk_with_light` arranged for comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkView {
    /// Chunk X.
    pub x: i32,
    /// Chunk Z.
    pub z: i32,
    /// Heightmap longs by `Heightmap.Types` id (wire order is not significant, R40).
    pub heightmaps: BTreeMap<i32, Vec<i64>>,
    /// Heightmap kinds sent more than once (the last copy is in `heightmaps`).
    pub duplicate_heightmaps: Vec<i32>,
    /// The concatenated section data exactly as sent.
    pub section_bytes: Vec<u8>,
    /// The same sections decoded, used only to describe differences.
    pub sections: Vec<DecodedSection>,
    /// Light exactly as sent.
    pub light: LightData,
    /// Block entities keyed by `(packed_xz, y)` (wire order is not significant).
    pub block_entities: BTreeMap<(u8, i16), BlockEntityView>,
    /// Keys sent more than once (the last copy is in `block_entities`).
    pub duplicate_block_entities: Vec<(u8, i16)>,
}

impl ChunkView {
    /// Arranges a decoded packet; `section_count` is the dimension's section count
    /// ([`OVERWORLD_SECTIONS`] in the overworld), which the packet itself does not carry.
    pub fn from_packet(packet: &LevelChunkWithLight, section_count: usize) -> Result<Self> {
        let mut heightmaps = BTreeMap::new();
        let mut duplicate_heightmaps = Vec::new();
        for heightmap in &packet.chunk.heightmaps {
            if heightmaps
                .insert(heightmap.kind.0, heightmap.data.clone())
                .is_some()
            {
                duplicate_heightmaps.push(heightmap.kind.0);
            }
        }
        let mut block_entities = BTreeMap::new();
        let mut duplicate_block_entities = Vec::new();
        for entity in &packet.chunk.block_entities {
            let key = (entity.packed_xz, entity.y);
            let view = BlockEntityView {
                kind: entity.kind.0,
                data: entity.data.0.clone(),
            };
            if block_entities.insert(key, view).is_some() {
                duplicate_block_entities.push(key);
            }
        }
        let section_bytes = packet.chunk.sections.0.clone();
        let sections = decode_sections(&section_bytes, section_count).with_context(|| {
            format!(
                "decoding the sections of chunk [{}, {}]",
                packet.x, packet.z
            )
        })?;
        Ok(Self {
            x: packet.x,
            z: packet.z,
            heightmaps,
            duplicate_heightmaps,
            section_bytes,
            sections,
            light: packet.light.clone(),
            block_entities,
            duplicate_block_entities,
        })
    }

    /// Decodes a captured `level_chunk_with_light`.
    pub fn from_captured(packet: &Captured, section_count: usize) -> Result<Self> {
        if packet.state != State::Play || packet.id != cb::LEVEL_CHUNK_WITH_LIGHT {
            bail!("{} is not a level_chunk_with_light", packet.name());
        }
        let decoded: LevelChunkWithLight = decode(packet)?;
        Self::from_packet(&decoded, section_count)
    }

    /// The chunk position.
    pub fn pos(&self) -> (i32, i32) {
        (self.x, self.z)
    }
}

/// Every chunk of a trace by position. A chunk sent more than once (after walking away and
/// back) keeps its last copy, which is what the client shows.
pub fn chunk_views(
    trace: &JoinTrace,
    section_count: usize,
) -> Result<BTreeMap<(i32, i32), ChunkView>> {
    let mut views = BTreeMap::new();
    for packet in trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::LEVEL_CHUNK_WITH_LIGHT)
    {
        let view = ChunkView::from_captured(packet, section_count)?;
        views.insert(view.pos(), view);
    }
    Ok(views)
}

/// Every difference between Paper's and Plank's copy of a chunk, one line each (empty means
/// equal under the comparison policy): section bytes and light byte-identical, heightmaps and
/// block entities equal as maps.
pub fn diff_chunk(paper: &ChunkView, plank: &ChunkView) -> Vec<String> {
    let mut out = Vec::new();
    if paper.pos() != plank.pos() {
        out.push(format!(
            "position: paper [{}, {}], plank [{}, {}]",
            paper.x, paper.z, plank.x, plank.z
        ));
    }
    diff_heightmaps(paper, plank, &mut out);
    diff_sections(paper, plank, &mut out);
    diff_light(&paper.light, &plank.light, &mut out);
    diff_block_entities(paper, plank, &mut out);
    let prefix = format!("chunk [{}, {}] ", plank.x, plank.z);
    out.into_iter()
        .map(|line| format!("{prefix}{line}"))
        .collect()
}

fn diff_heightmaps(paper: &ChunkView, plank: &ChunkView, out: &mut Vec<String>) {
    for (side, duplicates) in [
        ("paper", &paper.duplicate_heightmaps),
        ("plank", &plank.duplicate_heightmaps),
    ] {
        if !duplicates.is_empty() {
            out.push(format!(
                "heightmaps: {side} sent kinds {duplicates:?} twice"
            ));
        }
    }
    let kinds: BTreeSet<i32> = paper
        .heightmaps
        .keys()
        .chain(plank.heightmaps.keys())
        .copied()
        .collect();
    for kind in kinds {
        match (paper.heightmaps.get(&kind), plank.heightmaps.get(&kind)) {
            (Some(_), None) => out.push(format!("heightmap {kind}: missing in plank")),
            (None, Some(_)) => out.push(format!("heightmap {kind}: only in plank")),
            (Some(a), Some(b)) if a != b => {
                if a.len() == b.len() {
                    let first = first_difference(a, b).unwrap_or_default();
                    out.push(format!(
                        "heightmap {kind}: long {first} differs ({:#x} vs {:#x})",
                        a.get(first).copied().unwrap_or_default(),
                        b.get(first).copied().unwrap_or_default()
                    ));
                } else {
                    out.push(format!(
                        "heightmap {kind}: {} longs vs {}",
                        a.len(),
                        b.len()
                    ));
                }
            }
            _ => {}
        }
    }
}

fn diff_sections(paper: &ChunkView, plank: &ChunkView, out: &mut Vec<String>) {
    if paper.section_bytes == plank.section_bytes {
        return;
    }
    if paper.sections.len() != plank.sections.len() {
        out.push(format!(
            "sections: {} vs {}",
            paper.sections.len(),
            plank.sections.len()
        ));
    }
    let mut described = false;
    for (index, (a, b)) in paper.sections.iter().zip(&plank.sections).enumerate() {
        if a != b {
            described = true;
            out.push(format!("section {index}: {}", describe_section(a, b)));
        }
    }
    if !described {
        let offset = first_difference(&paper.section_bytes, &plank.section_bytes)
            .unwrap_or_else(|| paper.section_bytes.len().min(plank.section_bytes.len()));
        out.push(format!(
            "section bytes differ at offset {offset} ({} vs {} bytes) with equal decoded \
             contents (palette order or packing)",
            paper.section_bytes.len(),
            plank.section_bytes.len()
        ));
    }
}

/// What differs inside one decoded section, most significant first.
fn describe_section(a: &DecodedSection, b: &DecodedSection) -> String {
    let mut parts = Vec::new();
    if a.non_air != b.non_air {
        parts.push(format!("non_air {} vs {}", a.non_air, b.non_air));
    }
    if a.fluids != b.fluids {
        parts.push(format!("fluids {} vs {}", a.fluids, b.fluids));
    }
    let blocks = a
        .blocks
        .iter()
        .zip(&b.blocks)
        .filter(|(x, y)| x != y)
        .count();
    if let Some(i) = first_difference(&a.blocks, &b.blocks) {
        // Block index = y << 8 | z << 4 | x inside the section.
        parts.push(format!(
            "{blocks} blocks differ, first at ({}, {}, {}): state {} vs {}",
            i & 15,
            i >> 8,
            (i >> 4) & 15,
            a.blocks.get(i).copied().unwrap_or_default(),
            b.blocks.get(i).copied().unwrap_or_default()
        ));
    }
    if let Some(i) = first_difference(&a.biomes, &b.biomes) {
        // Biome index = y << 4 | z << 2 | x in 4x4x4 cells.
        parts.push(format!(
            "biomes differ, first at cell ({}, {}, {}): {} vs {}",
            i & 3,
            i >> 4,
            (i >> 2) & 3,
            a.biomes.get(i).copied().unwrap_or_default(),
            b.biomes.get(i).copied().unwrap_or_default()
        ));
    }
    if (a.block_bits, a.block_palette) != (b.block_bits, b.block_palette) {
        parts.push(format!(
            "block container {} bits / {} palette entries vs {} / {}",
            a.block_bits, a.block_palette, b.block_bits, b.block_palette
        ));
    }
    if (a.biome_bits, a.biome_palette) != (b.biome_bits, b.biome_palette) {
        parts.push(format!(
            "biome container {} bits / {} palette entries vs {} / {}",
            a.biome_bits, a.biome_palette, b.biome_bits, b.biome_palette
        ));
    }
    parts.join("; ")
}

/// Differences between two wire `LightData`. Indices are light indices: bit `i` is section
/// `min_section - 1 + i`.
pub fn diff_light(paper: &LightData, plank: &LightData, out: &mut Vec<String>) {
    if paper == plank {
        return;
    }
    let masks = [
        ("sky_mask", &paper.sky_mask, &plank.sky_mask),
        ("block_mask", &paper.block_mask, &plank.block_mask),
        (
            "empty_sky_mask",
            &paper.empty_sky_mask,
            &plank.empty_sky_mask,
        ),
        (
            "empty_block_mask",
            &paper.empty_block_mask,
            &plank.empty_block_mask,
        ),
    ];
    for (name, a, b) in masks {
        let differing = differing_bits(a, b);
        if !differing.is_empty() {
            out.push(format!("light {name}: bits {differing:?} differ"));
        }
    }
    for (name, mask_a, arrays_a, mask_b, arrays_b) in [
        (
            "sky",
            &paper.sky_mask,
            &paper.sky_light,
            &plank.sky_mask,
            &plank.sky_light,
        ),
        (
            "block",
            &paper.block_mask,
            &paper.block_light,
            &plank.block_mask,
            &plank.block_light,
        ),
    ] {
        let a = light_arrays(mask_a, arrays_a);
        let b = light_arrays(mask_b, arrays_b);
        for (side, arrays, mask) in [("paper", arrays_a, mask_a), ("plank", arrays_b, mask_b)] {
            let expected = set_bits(mask).len();
            if arrays.len() != expected {
                out.push(format!(
                    "light {name}: {side} sent {} arrays for {expected} mask bits",
                    arrays.len()
                ));
            }
        }
        for (index, array_a) in &a {
            match b.get(index) {
                Some(array_b) if array_a != array_b => {
                    let first = first_difference(array_a, array_b).unwrap_or_default();
                    out.push(format!(
                        "light {name} {index}: byte {first} differs ({:#04x} vs {:#04x})",
                        array_a.get(first).copied().unwrap_or_default(),
                        array_b.get(first).copied().unwrap_or_default()
                    ));
                }
                _ => {}
            }
        }
    }
}

/// Light arrays by light index, pairing the masks' set bits with the arrays in order.
fn light_arrays<'a>(
    mask: &BitSet,
    arrays: &'a [plank_protocol::types::ByteArray],
) -> BTreeMap<usize, &'a [u8]> {
    set_bits(mask)
        .into_iter()
        .zip(arrays)
        .map(|(index, array)| (index, array.0.as_slice()))
        .collect()
}

/// Upper bound of light indices: a 26.3 dimension has at most 4064 / 16 + 2 sections.
const MAX_LIGHT_BITS: usize = 256;

fn set_bits(mask: &BitSet) -> Vec<usize> {
    (0..MAX_LIGHT_BITS).filter(|&i| mask.get(i)).collect()
}

fn differing_bits(a: &BitSet, b: &BitSet) -> Vec<usize> {
    (0..MAX_LIGHT_BITS)
        .filter(|&i| a.get(i) != b.get(i))
        .collect()
}

fn diff_block_entities(paper: &ChunkView, plank: &ChunkView, out: &mut Vec<String>) {
    for (side, duplicates) in [
        ("paper", &paper.duplicate_block_entities),
        ("plank", &plank.duplicate_block_entities),
    ] {
        if !duplicates.is_empty() {
            out.push(format!(
                "block entities: {side} sent (packed_xz, y) {duplicates:?} twice"
            ));
        }
    }
    let keys: BTreeSet<(u8, i16)> = paper
        .block_entities
        .keys()
        .chain(plank.block_entities.keys())
        .copied()
        .collect();
    for key @ (packed_xz, y) in keys {
        let at = format!("block entity ({}, {y}, {})", packed_xz >> 4, packed_xz & 15);
        match (
            paper.block_entities.get(&key),
            plank.block_entities.get(&key),
        ) {
            (Some(_), None) => out.push(format!("{at}: missing in plank")),
            (None, Some(_)) => out.push(format!("{at}: only in plank")),
            (Some(a), Some(b)) => {
                if a.kind != b.kind {
                    out.push(format!("{at}: type {} vs {}", a.kind, b.kind));
                }
                match (&a.data, &b.data) {
                    (Some(x), Some(y)) => {
                        let mut paths = Vec::new();
                        nbt_diff(x, y, "$", &mut paths);
                        out.extend(paths.into_iter().map(|p| format!("{at}: {p}")));
                    }
                    (None, None) => {}
                    (Some(_), None) => out.push(format!("{at}: plank sent no tag")),
                    (None, Some(_)) => out.push(format!("{at}: paper sent no tag")),
                }
            }
            (None, None) => {}
        }
    }
}

/// NBT differences under the comparison policy (§7.1): compounds compare as maps (key order
/// is ignored), tag types must match exactly, lists compare in order, and an empty list
/// matches any empty list. Floating-point values compare by bits, so `-0.0` and `0.0` differ
/// like they do on disk. Each difference is pushed as `path: explanation`.
pub fn nbt_diff(paper: &Tag, plank: &Tag, path: &str, out: &mut Vec<String>) {
    if paper.tag_type() != plank.tag_type() {
        out.push(format!(
            "{path}: type {:?} vs {:?}",
            paper.tag_type(),
            plank.tag_type()
        ));
        return;
    }
    match (paper, plank) {
        (Tag::Compound(a), Tag::Compound(b)) => {
            for (key, value) in a.iter() {
                let child = format!("{path}.{key}");
                match b.get(key) {
                    Some(other) => nbt_diff(value, other, &child, out),
                    None => out.push(format!("{child}: missing in plank")),
                }
            }
            for (key, _) in b.iter() {
                if a.get(key).is_none() {
                    out.push(format!("{path}.{key}: only in plank"));
                }
            }
        }
        (Tag::List(a), Tag::List(b)) => {
            if a.len() == b.len() {
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    nbt_diff(x, y, &format!("{path}[{i}]"), out);
                }
            } else {
                out.push(format!("{path}: list length {} vs {}", a.len(), b.len()));
            }
        }
        (Tag::Float(a), Tag::Float(b)) if a.to_bits() != b.to_bits() => {
            out.push(format!("{path}: {a:?} vs {b:?}"));
        }
        (Tag::Double(a), Tag::Double(b)) if a.to_bits() != b.to_bits() => {
            out.push(format!("{path}: {a:?} vs {b:?}"));
        }
        (Tag::Float(_), Tag::Float(_)) | (Tag::Double(_), Tag::Double(_)) => {}
        (a, b) if a != b => out.push(format!("{path}: {a:?} vs {b:?}")),
        _ => {}
    }
}

/// The index of the first element that differs, or of the end of the shorter slice when one
/// is a prefix of the other; `None` when equal.
fn first_difference<T: PartialEq>(a: &[T], b: &[T]) -> Option<usize> {
    a.iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .or_else(|| (a.len() != b.len()).then(|| a.len().min(b.len())))
}

/// The first play `login` packet of a trace.
pub fn first_login(trace: &JoinTrace) -> Result<Login> {
    let packet = trace
        .first(State::Play, cb::LOGIN)
        .context("the trace has no play login packet")?;
    packet
        .decode_spawn_form()
        .context("decoding the play login packet")
}

/// The first `player_position` of a trace (the spawn teleport).
pub fn first_position(trace: &JoinTrace) -> Result<PlayerPosition> {
    let packet = trace
        .first(State::Play, cb::PLAYER_POSITION)
        .context("the trace has no player_position packet")?;
    decode(packet).context("decoding the first player_position packet")
}

/// Differences between two play `login` packets over exactly the fields of the M3 design
/// (§7.4): `entity_id` is excluded (it counts entities created since start), and so are
/// `online_mode` and `spawn.is_debug`, which are not on the list. `levels` is compared
/// because throwaway Paper servers run with the nether and end disabled (D1).
pub fn login_diff(paper: &Login, plank: &Login) -> Vec<String> {
    let mut out = Vec::new();
    let mut field = |name: &str, a: String, b: String| {
        if a != b {
            out.push(format!("login {name}: paper {a}, plank {b}"));
        }
    };
    field("hardcore", fmt(&paper.hardcore), fmt(&plank.hardcore));
    field("levels", fmt(&paper.levels), fmt(&plank.levels));
    field(
        "max_players",
        fmt(&paper.max_players),
        fmt(&plank.max_players),
    );
    field(
        "view_distance",
        fmt(&paper.view_distance),
        fmt(&plank.view_distance),
    );
    field(
        "simulation_distance",
        fmt(&paper.simulation_distance),
        fmt(&plank.simulation_distance),
    );
    field(
        "reduced_debug_info",
        fmt(&paper.reduced_debug_info),
        fmt(&plank.reduced_debug_info),
    );
    field(
        "show_death_screen",
        fmt(&paper.show_death_screen),
        fmt(&plank.show_death_screen),
    );
    field(
        "do_limited_crafting",
        fmt(&paper.do_limited_crafting),
        fmt(&plank.do_limited_crafting),
    );
    field(
        "enforces_secure_chat",
        fmt(&paper.enforces_secure_chat),
        fmt(&plank.enforces_secure_chat),
    );
    let (a, b) = (&paper.spawn, &plank.spawn);
    field(
        "spawn.dimension_type",
        fmt(&a.dimension_type),
        fmt(&b.dimension_type),
    );
    field("spawn.dimension", fmt(&a.dimension), fmt(&b.dimension));
    field(
        "spawn.hashed_seed",
        fmt(&a.hashed_seed),
        fmt(&b.hashed_seed),
    );
    field("spawn.game_mode", fmt(&a.game_mode), fmt(&b.game_mode));
    field(
        "spawn.previous_game_mode",
        fmt(&a.previous_game_mode),
        fmt(&b.previous_game_mode),
    );
    field("spawn.is_flat", fmt(&a.is_flat), fmt(&b.is_flat));
    field(
        "spawn.last_death_location",
        fmt(&a.last_death_location),
        fmt(&b.last_death_location),
    );
    field(
        "spawn.portal_cooldown",
        fmt(&a.portal_cooldown),
        fmt(&b.portal_cooldown),
    );
    field("spawn.sea_level", fmt(&a.sea_level), fmt(&b.sea_level));
    out
}

fn fmt<T: std::fmt::Debug>(value: &T) -> String {
    format!("{value:?}")
}

/// Compares the first play `login` packets of two traces with [`login_diff`]; the error
/// lists every differing field.
pub fn login_eq(paper: &JoinTrace, plank: &JoinTrace) -> Result<()> {
    let paper = first_login(paper).context("paper")?;
    let plank = first_login(plank).context("plank")?;
    let differences = login_diff(&paper, &plank);
    if differences.is_empty() {
        Ok(())
    } else {
        bail!("login packets differ:\n{}", differences.join("\n"))
    }
}

/// Differences between two `player_position` packets on x, y, z, yaw and pitch, compared by
/// bits (the values come from the same stored doubles and floats); `teleport_id`, the
/// velocity and the relative flags are excluded (§7.4).
pub fn position_diff(paper: &PlayerPosition, plank: &PlayerPosition) -> Vec<String> {
    let mut out = Vec::new();
    for (name, a, b) in [
        ("x", paper.x, plank.x),
        ("y", paper.y, plank.y),
        ("z", paper.z, plank.z),
    ] {
        if a.to_bits() != b.to_bits() {
            out.push(format!("position {name}: paper {a:?}, plank {b:?}"));
        }
    }
    for (name, a, b) in [
        ("yaw", paper.yaw, plank.yaw),
        ("pitch", paper.pitch, plank.pitch),
    ] {
        if a.to_bits() != b.to_bits() {
            out.push(format!("position {name}: paper {a:?}, plank {b:?}"));
        }
    }
    out
}

/// Compares the first `player_position` of two traces with [`position_diff`]; the error
/// lists every differing field.
pub fn first_position_eq(paper: &JoinTrace, plank: &JoinTrace) -> Result<()> {
    let paper = first_position(paper).context("paper")?;
    let plank = first_position(plank).context("plank")?;
    let differences = position_diff(&paper, &plank);
    if differences.is_empty() {
        Ok(())
    } else {
        bail!("first positions differ:\n{}", differences.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests on traces captured from Plank in-process (one capture per test process)
    //! and on Paper's captured block entities (`block_entities/probe_be.update_tags.json`),
    //! mutated field by field.

    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::OnceLock;
    use std::time::Duration;

    use plank_protocol::Encode;
    use plank_protocol::packets::play::{ChunkBlockEntity, GlobalPos, OptionalGameMode};
    use plank_protocol::types::{Nbt, VarInt};
    use plank_types::{BlockPos, Identifier};

    use super::*;
    use crate::client::Session;
    use crate::fixtures;
    use crate::harness::start_plank;

    /// A named change to one login field.
    type LoginMutation = (&'static str, fn(&mut Login));

    /// A named change to one position field.
    type PositionMutation = (&'static str, fn(&mut PlayerPosition));

    /// A join captured from Plank: spawn chunks, login and the spawn teleport.
    fn captured() -> &'static JoinTrace {
        static CAPTURE: OnceLock<JoinTrace> = OnceLock::new();
        CAPTURE.get_or_init(|| {
            let server = start_plank(Some(256)).unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let trace = runtime
                .block_on(async {
                    let mut session = Session::join(server.local_addr(), "CompareE").await?;
                    session.wait_chunks(49, Duration::from_secs(60)).await?;
                    session.disconnect().await
                })
                .unwrap();
            server.shutdown();
            trace
        })
    }

    /// Replaces the body of the first packet with `id` in a copy of `trace`.
    fn with_packet<P: Encode>(trace: &JoinTrace, id: i32, packet: &P) -> JoinTrace {
        let mut copy = trace.clone();
        let target = copy
            .packets
            .iter_mut()
            .find(|p| p.state == State::Play && p.id == id)
            .unwrap();
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        target.body = body;
        copy
    }

    fn chunk_packet(trace: &JoinTrace, pos: (i32, i32)) -> LevelChunkWithLight {
        trace
            .in_state(State::Play)
            .filter(|p| p.id == cb::LEVEL_CHUNK_WITH_LIGHT)
            .map(|p| decode::<LevelChunkWithLight>(p).unwrap())
            .find(|c| (c.x, c.z) == pos)
            .unwrap()
    }

    fn view(packet: &LevelChunkWithLight) -> ChunkView {
        ChunkView::from_packet(packet, OVERWORLD_SECTIONS).unwrap()
    }

    #[test]
    fn chunk_views_cover_every_chunk_and_equal_themselves() {
        let trace = captured();
        let views = chunk_views(trace, OVERWORLD_SECTIONS).unwrap();
        assert_eq!(views.len(), crate::client::chunk_positions(trace).len());
        assert!(views.len() >= 49);
        for view in views.values() {
            assert_eq!(view.sections.len(), OVERWORLD_SECTIONS);
            assert!(diff_chunk(view, view).is_empty());
        }
        let spawn = &views[&(0, 0)];
        // Plank sends the three client heightmaps (R40).
        assert_eq!(
            spawn.heightmaps.keys().copied().collect::<Vec<_>>(),
            [1, 4, 5]
        );
    }

    #[test]
    fn heightmaps_compare_as_a_map() {
        let packet = chunk_packet(captured(), (0, 0));
        let mut reordered = packet.clone();
        reordered.chunk.heightmaps.reverse();
        assert_ne!(packet, reordered);
        assert!(diff_chunk(&view(&packet), &view(&reordered)).is_empty());

        let mut changed = packet.clone();
        changed.chunk.heightmaps[1].data[3] ^= 1;
        let kind = changed.chunk.heightmaps[1].kind.0;
        let diff = diff_chunk(&view(&packet), &view(&changed));
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert!(
            diff[0].starts_with(&format!("chunk [0, 0] heightmap {kind}: long 3 differs")),
            "{diff:?}"
        );

        let mut missing = packet.clone();
        missing.chunk.heightmaps.remove(0);
        let diff = diff_chunk(&view(&packet), &view(&missing));
        assert!(diff[0].ends_with("missing in plank"), "{diff:?}");
        let diff = diff_chunk(&view(&missing), &view(&packet));
        assert!(diff[0].ends_with("only in plank"), "{diff:?}");

        let mut duplicated = packet.clone();
        let copy = duplicated.chunk.heightmaps[0].clone();
        duplicated.chunk.heightmaps.push(copy);
        let diff = diff_chunk(&view(&packet), &view(&duplicated));
        assert!(
            diff.iter().any(|d| d.contains("plank sent kinds")),
            "{diff:?}"
        );
    }

    #[test]
    fn section_differences_are_located() {
        let packet = chunk_packet(captured(), (0, 0));
        let original = view(&packet);
        let mut changed = packet.clone();
        // Section 0 starts with non_air (2 bytes), fluids (2 bytes), bits (1 byte); flip the
        // non-air count, which changes the bytes but no block.
        changed.chunk.sections.0[1] ^= 1;
        let diff = diff_chunk(&original, &view(&changed));
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert!(
            diff[0].starts_with("chunk [0, 0] section 0: non_air"),
            "{diff:?}"
        );

        // A section whose block container is indirect (the flat world's bottom section has
        // bedrock, dirt and grass) gets one data long changed: blocks differ.
        let bits = packet.chunk.sections.0[4];
        assert!(bits > 0, "section 0 should be paletted, got {bits} bits");
        let mut data = &packet.chunk.sections.0[5..];
        let palette_len = {
            use plank_protocol::Decode;
            let len = VarInt::decode(&mut data).unwrap().0;
            for _ in 0..len {
                VarInt::decode(&mut data).unwrap();
            }
            len
        };
        assert!(palette_len >= 2);
        let data_start = packet.chunk.sections.0.len() - data.len();
        let mut blocks_changed = packet.clone();
        // The last byte of the first long holds block 0's low bits: index 0 gets another
        // palette entry.
        blocks_changed.chunk.sections.0[data_start + 7] ^= 1;
        let diff = diff_chunk(&original, &view(&blocks_changed));
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert!(diff[0].contains("section 0:"), "{diff:?}");
        assert!(
            diff[0].contains("blocks differ, first at (0, 0, 0)"),
            "{diff:?}"
        );
    }

    #[test]
    fn equal_contents_with_different_bytes_are_reported() {
        let packet = chunk_packet(captured(), (0, 0));
        let original = view(&packet);
        let mut altered = original.clone();
        altered.section_bytes.push(0);
        let diff = diff_chunk(&original, &altered);
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert!(diff[0].contains("equal decoded contents"), "{diff:?}");
    }

    #[test]
    fn light_differences_are_located() {
        let packet = chunk_packet(captured(), (0, 0));
        let original = view(&packet);
        assert!(!packet.light.sky_light.is_empty());

        let mut array_changed = packet.clone();
        array_changed.light.sky_light[0].0[100] ^= 0x10;
        let first_sky = set_bits(&packet.light.sky_mask)[0];
        let diff = diff_chunk(&original, &view(&array_changed));
        assert_eq!(
            diff,
            [format!(
                "chunk [0, 0] light sky {first_sky}: byte 100 differs ({:#04x} vs {:#04x})",
                packet.light.sky_light[0].0[100],
                packet.light.sky_light[0].0[100] ^ 0x10
            )]
        );

        let mut mask_changed = packet.clone();
        let free = (0..30)
            .find(|&i| !packet.light.empty_block_mask.get(i) && !packet.light.block_mask.get(i))
            .unwrap();
        mask_changed.light.empty_block_mask.set(free);
        let diff = diff_chunk(&original, &view(&mask_changed));
        assert_eq!(
            diff,
            [format!(
                "chunk [0, 0] light empty_block_mask: bits [{free}] differ"
            )]
        );

        let mut array_dropped = packet.clone();
        array_dropped.light.sky_light.pop();
        let diff = diff_chunk(&original, &view(&array_dropped));
        assert!(
            diff.iter().any(|d| d.contains("plank sent")
                && d.contains(&format!(
                    "arrays for {} mask bits",
                    packet.light.sky_light.len()
                ))),
            "{diff:?}"
        );
    }

    /// Paper's block entities of probe chunk (0, 0), from the captured update tags.
    fn paper_block_entities() -> Vec<ChunkBlockEntity> {
        let json = fixtures::read("block_entities/probe_be.update_tags.json").unwrap();
        let json: serde_json::Value = serde_json::from_slice(&json).unwrap();
        let chunk = json["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["x"] == 0 && c["z"] == 0)
            .unwrap();
        chunk["block_entities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|be| {
                let hex = be["raw_hex"].as_str().unwrap();
                let bytes: Vec<u8> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect();
                let (tag, used) = plank_nbt::from_network_bytes(&bytes).unwrap();
                assert_eq!(used, bytes.len());
                ChunkBlockEntity {
                    packed_xz: u8::try_from(be["packed_xz"].as_u64().unwrap()).unwrap(),
                    y: i16::try_from(be["y"].as_i64().unwrap()).unwrap(),
                    kind: VarInt(i32::try_from(be["type_id"].as_i64().unwrap()).unwrap()),
                    data: Nbt(tag),
                }
            })
            .collect()
    }

    #[test]
    fn block_entities_compare_as_a_map_keyed_by_packed_xz_and_y() {
        let mut packet = chunk_packet(captured(), (0, 0));
        packet.chunk.block_entities = paper_block_entities();
        assert!(packet.chunk.block_entities.len() > 5);
        let paper = view(&packet);
        assert_eq!(
            paper.block_entities.len(),
            packet.chunk.block_entities.len()
        );
        let spawner = &paper.block_entities[&(20, -60)];
        assert_eq!(spawner.kind, 9);

        let mut reordered = packet.clone();
        reordered.chunk.block_entities.reverse();
        assert!(diff_chunk(&paper, &view(&reordered)).is_empty());

        // Compound key order is not significant either.
        let mut keys_reordered = packet.clone();
        for entity in &mut keys_reordered.chunk.block_entities {
            if let Some(Tag::Compound(c)) = &entity.data.0 {
                let mut reversed = plank_nbt::Compound::new();
                let entries: Vec<_> = c.iter().map(|(k, v)| (k.to_owned(), v.clone())).collect();
                for (k, v) in entries.into_iter().rev() {
                    reversed.insert(k, v);
                }
                entity.data.0 = Some(Tag::Compound(reversed));
            }
        }
        assert!(diff_chunk(&paper, &view(&keys_reordered)).is_empty());

        // The spawner's MinSpawnDelay as an Int instead of a Short: exact tag types.
        let mut retyped = packet.clone();
        let spawner = retyped
            .chunk
            .block_entities
            .iter_mut()
            .find(|e| (e.packed_xz, e.y) == (20, -60))
            .unwrap();
        let Some(Tag::Compound(c)) = &mut spawner.data.0 else {
            panic!("spawner tag")
        };
        c.insert("MinSpawnDelay", Tag::Int(200));
        let diff = diff_chunk(&paper, &view(&retyped));
        assert_eq!(
            diff,
            ["chunk [0, 0] block entity (1, -60, 4): $.MinSpawnDelay: type Short vs Int"]
        );

        let mut kind_changed = packet.clone();
        kind_changed.chunk.block_entities[0].kind = VarInt(77);
        let diff = diff_chunk(&paper, &view(&kind_changed));
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert!(diff[0].contains("type"), "{diff:?}");

        let mut dropped = packet.clone();
        let gone = dropped.chunk.block_entities.remove(1);
        let diff = diff_chunk(&paper, &view(&dropped));
        assert_eq!(
            diff,
            [format!(
                "chunk [0, 0] block entity ({}, {}, {}): missing in plank",
                gone.packed_xz >> 4,
                gone.y,
                gone.packed_xz & 15
            )]
        );

        let mut duplicated = packet.clone();
        let copy = duplicated.chunk.block_entities[0].clone();
        duplicated.chunk.block_entities.push(copy);
        let diff = diff_chunk(&paper, &view(&duplicated));
        assert!(diff.iter().any(|d| d.contains("twice")), "{diff:?}");
    }

    #[test]
    fn nbt_diff_follows_the_policy() {
        let mut out = Vec::new();
        nbt_diff(&Tag::List(vec![]), &Tag::List(vec![]), "$", &mut out);
        nbt_diff(&Tag::Float(1.5), &Tag::Float(1.5), "$", &mut out);
        assert!(out.is_empty());
        nbt_diff(&Tag::Float(0.0), &Tag::Float(-0.0), "$", &mut out);
        nbt_diff(
            &Tag::List(vec![Tag::Int(1)]),
            &Tag::List(vec![Tag::Int(1), Tag::Int(2)]),
            "$.l",
            &mut out,
        );
        nbt_diff(
            &Tag::LongArray(vec![1, 2]),
            &Tag::LongArray(vec![1, 3]),
            "$.a",
            &mut out,
        );
        assert_eq!(
            out,
            [
                "$: 0.0 vs -0.0",
                "$.l: list length 1 vs 2",
                "$.a: LongArray([1, 2]) vs LongArray([1, 3])"
            ]
        );
    }

    #[test]
    fn chunk_views_keep_the_last_copy_and_reject_other_packets() {
        let trace = captured();
        let original = chunk_packet(trace, (0, 0));
        let mut resent = original.clone();
        resent.chunk.heightmaps[0].data[0] ^= 1;
        let mut body = Vec::new();
        resent.encode(&mut body).unwrap();
        let mut copy = trace.clone();
        copy.packets.push(Captured {
            state: State::Play,
            id: cb::LEVEL_CHUNK_WITH_LIGHT,
            body,
            version: plank_data::GameVersion::V26_3,
        });
        let views = chunk_views(&copy, OVERWORLD_SECTIONS).unwrap();
        assert_eq!(views[&(0, 0)], view(&resent));

        let login = trace.first(State::Play, cb::LOGIN).unwrap();
        assert!(ChunkView::from_captured(login, OVERWORLD_SECTIONS).is_err());
    }

    #[test]
    fn login_eq_ignores_entity_id_and_detects_each_listed_field() {
        let trace = captured();
        let login = first_login(trace).unwrap();
        login_eq(trace, trace).unwrap();

        let mut other = login.clone();
        other.entity_id += 1000;
        login_eq(trace, &with_packet(trace, cb::LOGIN, &other)).unwrap();

        let mutations: [LoginMutation; 18] = [
            ("hardcore", |l| l.hardcore = !l.hardcore),
            ("levels", |l| {
                l.levels.push(Identifier::minecraft("the_nether").unwrap());
            }),
            ("max_players", |l| l.max_players.0 += 1),
            ("view_distance", |l| l.view_distance.0 += 1),
            ("simulation_distance", |l| l.simulation_distance.0 += 1),
            ("reduced_debug_info", |l| {
                l.reduced_debug_info = !l.reduced_debug_info;
            }),
            ("show_death_screen", |l| {
                l.show_death_screen = !l.show_death_screen;
            }),
            ("do_limited_crafting", |l| {
                l.do_limited_crafting = !l.do_limited_crafting;
            }),
            ("enforces_secure_chat", |l| {
                l.enforces_secure_chat = !l.enforces_secure_chat;
            }),
            ("spawn.dimension_type", |l| l.spawn.dimension_type.0 += 1),
            ("spawn.dimension", |l| {
                l.spawn.dimension = Identifier::minecraft("the_end").unwrap();
            }),
            ("spawn.hashed_seed", |l| l.spawn.hashed_seed ^= 1),
            ("spawn.game_mode", |l| {
                l.spawn.game_mode.0 = 3 - l.spawn.game_mode.0;
            }),
            ("spawn.previous_game_mode", |l| {
                l.spawn.previous_game_mode = match l.spawn.previous_game_mode.0 {
                    Some(_) => OptionalGameMode(None),
                    None => OptionalGameMode(Some(1)),
                };
            }),
            ("spawn.is_flat", |l| l.spawn.is_flat = !l.spawn.is_flat),
            ("spawn.last_death_location", |l| {
                l.spawn.last_death_location = match l.spawn.last_death_location {
                    Some(_) => None,
                    None => Some(GlobalPos {
                        dimension: Identifier::minecraft("overworld").unwrap(),
                        pos: BlockPos::new(1, 2, 3),
                    }),
                };
            }),
            ("spawn.portal_cooldown", |l| l.spawn.portal_cooldown.0 += 1),
            ("spawn.sea_level", |l| l.spawn.sea_level.0 += 1),
        ];
        for (name, mutate) in mutations {
            let mut changed = login.clone();
            mutate(&mut changed);
            assert_ne!(changed, login, "{name} mutation is a no-op");
            let diff = login_diff(&login, &changed);
            assert_eq!(diff.len(), 1, "{name}: {diff:?}");
            assert!(diff[0].starts_with(&format!("login {name}: ")), "{diff:?}");
            let error = login_eq(trace, &with_packet(trace, cb::LOGIN, &changed)).unwrap_err();
            assert!(
                error.to_string().contains(&format!("login {name}: ")),
                "{error}"
            );
        }

        // Fields outside the list are not compared.
        let mut unlisted = login.clone();
        unlisted.online_mode = !unlisted.online_mode;
        unlisted.spawn.is_debug = !unlisted.spawn.is_debug;
        assert!(login_diff(&login, &unlisted).is_empty());

        assert!(login_eq(&JoinTrace::default(), trace).is_err());
    }

    #[test]
    fn first_position_eq_compares_coordinates_and_angles_only() {
        let trace = captured();
        let position = first_position(trace).unwrap();
        first_position_eq(trace, trace).unwrap();

        let mut ignored = position.clone();
        ignored.teleport_id.0 += 5;
        ignored.delta_x += 1.0;
        ignored.relative ^= plank_protocol::packets::play::relative::X;
        first_position_eq(trace, &with_packet(trace, cb::PLAYER_POSITION, &ignored)).unwrap();

        let mutations: [PositionMutation; 5] = [
            ("x", |p| p.x += 0.5),
            ("y", |p| p.y += 1.0),
            ("z", |p| p.z -= 0.25),
            ("yaw", |p| p.yaw += 90.0),
            ("pitch", |p| p.pitch += 10.0),
        ];
        for (name, mutate) in mutations {
            let mut changed = position.clone();
            mutate(&mut changed);
            let diff = position_diff(&position, &changed);
            assert_eq!(diff.len(), 1, "{name}: {diff:?}");
            assert!(
                diff[0].starts_with(&format!("position {name}: ")),
                "{diff:?}"
            );
            let error =
                first_position_eq(trace, &with_packet(trace, cb::PLAYER_POSITION, &changed))
                    .unwrap_err();
            assert!(
                error.to_string().contains(&format!("position {name}: ")),
                "{error}"
            );
        }

        // Only the first position is compared: a later teleport elsewhere does not matter.
        let mut later = trace.clone();
        let mut moved = position.clone();
        moved.x += 100.0;
        let mut body = Vec::new();
        moved.encode(&mut body).unwrap();
        later.packets.push(Captured {
            state: State::Play,
            id: cb::PLAYER_POSITION,
            body,
            version: plank_data::GameVersion::V26_3,
        });
        first_position_eq(trace, &later).unwrap();
    }
}
