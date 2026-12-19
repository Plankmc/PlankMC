//! `/fillbiome <from> <to> <biome> [replace <filter>]` (level 2; vanilla
//! `FillBiomeCommand`).
//!
//! In 26.3 the corners are rounded down to 4×4×4 cells and the region is quantized cells;
//! in 26.4 the region is exact blocks. A region larger than the `max_block_modifications`
//! game rule fails with `commands.fillbiome.toobig` (the limit, the volume), and any chunk
//! of the region not loaded fails with `argument.pos.unloaded`. Only chunks that changed
//! count, are marked unsaved and have their biomes resent to the players who see them
//! (`chunks_biomes`); when nothing changed the command fails with
//! `commands.fillbiome.no_changes`. The answer counts changed entries (cells in 26.3,
//! blocks in 26.4) and is broadcast to operators. Biomes touch neither heightmaps nor
//! light, and every biome read (weather, colours, spawn lists, brittle ice) sees the new
//! biome at once because they all read the same containers.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_protocol::packets::play::{ChunkBiomeData, ChunksBiomes};
use plank_protocol::types::ByteArray;
use plank_types::text::{TextComponent, TranslationArg};
use plank_types::{BlockPos, ChunkPos, Identifier};

use super::setblock::loaded_block_pos;
use crate::game::chunk_packet::encode_chunk_biomes;
use crate::game::commands::arguments::{
    BlockPosArgument, ResourceArgument, ResourceOrTagArgument, ResourceOrTagRef, ResourceRef,
};
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// The game rule limiting the region's volume.
const MAX_BLOCK_MODIFICATIONS: &str = "max_block_modifications";

/// Its default.
const DEFAULT_MAX_BLOCK_MODIFICATIONS: i32 = 32_768;

/// The biome registry.
const BIOME_REGISTRY: &str = "minecraft:worldgen/biome";

pub(super) fn register(registry: &mut CommandRegistry) {
    let Ok(registry_id) = Identifier::minecraft("worldgen/biome") else {
        return;
    };
    let biome = argument("biome", ResourceArgument::new(registry_id.clone()))
        .runs(registry, fill)
        .then(literal("replace").then(
            argument("filter", ResourceOrTagArgument::new(registry_id)).runs(registry, fill),
        ));
    let node = literal("fillbiome")
        .requires(Requirement::Level(LEVEL))
        .then(
            argument("from", BlockPosArgument).then(argument("to", BlockPosArgument).then(biome)),
        );
    registry.register(node);
}

/// `quantize`: a block coordinate down to its 4×4×4 cell's corner (`QuartPos`).
fn quantize(value: i32) -> i32 {
    (value >> 2) << 2
}

fn quantize_pos(pos: BlockPos) -> BlockPos {
    BlockPos::new(quantize(pos.x), quantize(pos.y), quantize(pos.z))
}

/// Whether a biome id passes the `replace` filter (any biome without one).
fn filter_matches(filter: Option<&ResourceOrTagRef>, id: u32) -> bool {
    let Some(wanted) = filter else {
        return true;
    };
    if wanted.tag {
        plank_data::tags::registry_tag(BIOME_REGISTRY, wanted.id.as_str())
            .is_some_and(|tag| tag.contains(id))
    } else {
        plank_data::registry::synced_registry(BIOME_REGISTRY)
            .and_then(|registry| registry.id_of(wanted.id.as_str()))
            == Some(id)
    }
}

fn fill(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let from_raw = loaded_block_pos(context, exec, "from")?;
    let to_raw = loaded_block_pos(context, exec, "to")?;
    let biome_ref = context.argument::<ResourceRef>("biome")?.clone();
    let filter = context.argument::<ResourceOrTagRef>("filter").ok().cloned();
    let Some(biome) = plank_game::environment::climate::biome_id(biome_ref.id.as_str()) else {
        return Err(command_error_key_with(
            "argument.resource.not_found",
            vec![
                TranslationArg::Component(TextComponent::text(biome_ref.id.to_string())),
                TranslationArg::Component(TextComponent::text(BIOME_REGISTRY.to_owned())),
            ],
        ));
    };
    let version_26_4 = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
    let (from, to) = if version_26_4 {
        (from_raw, to_raw)
    } else {
        (quantize_pos(from_raw), quantize_pos(to_raw))
    };
    let region = Region::from_corners(from, to);
    let limit = exec
        .state()
        .game_rule_int(MAX_BLOCK_MODIFICATIONS)
        .unwrap_or(DEFAULT_MAX_BLOCK_MODIFICATIONS);
    let volume = region.volume();
    if volume > i64::from(limit) {
        return Err(command_error_key_with(
            "commands.fillbiome.toobig",
            vec![TranslationArg::Int(limit), TranslationArg::Long(volume)],
        ));
    }
    // Every chunk of the region must be loaded before anything changes.
    let chunks = region_chunks(&region);
    for pos in &chunks {
        if !exec.state().world.chunks.is_held(*pos) {
            return Err(command_error_key("argument.pos.unloaded", vec![]));
        }
    }
    let mut changed: i32 = 0;
    let mut changed_chunks: Vec<ChunkPos> = Vec::new();
    for pos in &chunks {
        let before = changed;
        let Some(chunk) = exec.state().world.chunks.get_mut(*pos) else {
            return Err(command_error_key("argument.pos.unloaded", vec![]));
        };
        let region_ref = &region;
        let filter_ref = filter.as_ref();
        chunk.fill_biomes(version_26_4, &mut |x, y, z, current| {
            if region_ref.contains(x, y, z) && filter_matches(filter_ref, current) {
                if current != biome {
                    changed = changed.saturating_add(1);
                }
                biome
            } else {
                current
            }
        });
        if changed > before {
            changed_chunks.push(*pos);
        }
    }
    if changed == 0 {
        return Err(command_error_key("commands.fillbiome.no_changes", vec![]));
    }
    resend_biomes(exec, &changed_chunks);
    let message = TextComponent::translatable_with(
        "commands.fillbiome.success.count",
        vec![
            TranslationArg::Int(changed),
            TranslationArg::Int(region.min.x),
            TranslationArg::Int(region.min.y),
            TranslationArg::Int(region.min.z),
            TranslationArg::Int(region.max.x),
            TranslationArg::Int(region.max.y),
            TranslationArg::Int(region.max.z),
        ],
    );
    exec.success(message, true);
    Ok(changed.into())
}

/// The chunks of the region, z-major then x (`SectionPos.blockToSectionCoord` ranges).
fn region_chunks(region: &Region) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for chunk_z in (region.min.z >> 4)..=(region.max.z >> 4) {
        for chunk_x in (region.min.x >> 4)..=(region.max.x >> 4) {
            out.push(ChunkPos::new(chunk_x, chunk_z));
        }
    }
    out
}

/// Sends each changed chunk's biomes to the players tracking it, one packet per player
/// with only their chunks (`ChunkMap.resendBiomesForChunks`).
fn resend_biomes(exec: &mut Exec<'_>, chunks: &[ChunkPos]) {
    if chunks.is_empty() {
        return;
    }
    let level = exec.source().level;
    let mut entries: Vec<(ChunkPos, ByteArray)> = Vec::new();
    for pos in chunks {
        let Some(chunk) = exec.state().world.chunks.get(*pos) else {
            continue;
        };
        match encode_chunk_biomes(chunk) {
            Ok(buffer) => entries.push((*pos, ByteArray(buffer))),
            Err(error) => tracing::warn!("failed to encode the biomes of {pos}: {error}"),
        }
    }
    if entries.is_empty() {
        return;
    }
    let mut connections: Vec<plank_ports::ConnectionId> =
        exec.state().players.keys().copied().collect();
    connections.sort_unstable();
    for connection in connections {
        let Some(player) = exec.state().players.get(&connection) else {
            continue;
        };
        if player.level() != level {
            continue;
        }
        let mine: Vec<ChunkBiomeData> = entries
            .iter()
            .filter(|(pos, _)| player.is_chunk_sent(*pos))
            .map(|(pos, buffer)| ChunkBiomeData {
                pos: *pos,
                buffer: buffer.clone(),
            })
            .collect();
        if mine.is_empty() {
            continue;
        }
        let packet = ChunksBiomes { chunks: mine };
        if let Some(player) = exec.state().players.get_mut(&connection) {
            player.send(&packet);
        }
    }
}

/// A box of blocks, both corners inclusive (`BoundingBox.fromCorners`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Region {
    min: BlockPos,
    max: BlockPos,
}

impl Region {
    fn from_corners(a: BlockPos, b: BlockPos) -> Self {
        Self {
            min: BlockPos::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)),
            max: BlockPos::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)),
        }
    }

    fn volume(&self) -> i64 {
        let span = |min: i32, max: i32| i64::from(max) - i64::from(min) + 1;
        span(self.min.x, self.max.x) * span(self.min.y, self.max.y) * span(self.min.z, self.max.z)
    }

    fn contains(&self, x: i32, y: i32, z: i32) -> bool {
        x >= self.min.x
            && x <= self.max.x
            && y >= self.min.y
            && y <= self.max.y
            && z >= self.min.z
            && z <= self.max.z
    }
}

#[cfg(test)]
mod tests {
    use plank_protocol::Decode;
    use plank_protocol::packets::play::ChunksBiomes;
    use plank_types::{BlockPos, ChunkPos};

    use super::super::setblock::test_support::{args, key, server};
    use super::Region;

    fn biome_id(name: &str) -> u32 {
        plank_game::environment::climate::biome_id(name).unwrap()
    }

    /// The container biome at `pos` (cell in 26.3, block in 26.4: `Section.biome_at` reads
    /// the container's own grid).
    fn container_biome(
        server: &super::super::setblock::test_support::Server,
        pos: BlockPos,
    ) -> u32 {
        let chunk = server
            .state
            .world
            .chunks
            .get(pos.chunk())
            .expect("loaded chunk");
        let offset = usize::try_from(pos.y - chunk.min_y()).unwrap_or(0);
        let section = &chunk.sections()[offset >> 4];
        section.biome_at(
            usize::try_from(pos.x & 15).unwrap_or(0),
            offset & 15,
            usize::try_from(pos.z & 15).unwrap_or(0),
        )
    }

    #[test]
    fn region_and_quantize() {
        let region = Region::from_corners(BlockPos::new(3, -57, 0), BlockPos::new(0, -60, 2));
        assert_eq!(region.volume(), 4 * 4 * 3);
        assert!(region.contains(1, -58, 2));
        assert!(!region.contains(3, -56, 2));
        assert_eq!(super::quantize(-1), -4);
        assert_eq!(super::quantize(3), 0);
        assert_eq!(super::quantize(-60), -60);
    }

    #[test]
    fn fills_cells_in_26_3_and_blocks_in_26_4() {
        let mut server = server();
        let plain_pos = BlockPos::new(8, -60, 8);
        let before = container_biome(&server, plain_pos);
        // 26.3: the 4x4x4 region is one cell.
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            server.run("fillbiome 0 -60 0 3 -57 3 minecraft:desert");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.fillbiome.success.count");
            assert_eq!(args(&chats[0]), ["1", "0", "-60", "0", "0", "-60", "0"]);
            assert_eq!(
                container_biome(&server, BlockPos::new(0, -60, 0)),
                biome_id("minecraft:desert")
            );
            assert_eq!(
                container_biome(&server, BlockPos::new(3, -57, 3)),
                biome_id("minecraft:desert")
            );
            assert_eq!(container_biome(&server, plain_pos), before);
        });
        // 26.4: the same corners are 64 blocks.
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            server.run("fillbiome 4 -60 4 7 -57 7 minecraft:jungle");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.fillbiome.success.count");
            assert_eq!(args(&chats[0])[0], "64");
            assert_eq!(
                container_biome(&server, BlockPos::new(7, -57, 7)),
                biome_id("minecraft:jungle")
            );
            assert_eq!(container_biome(&server, BlockPos::new(8, -60, 8)), before);
        });
    }

    #[test]
    fn replace_filter_by_biome_and_by_tag() {
        let mut server = server();
        server.run("fillbiome 0 -60 0 3 -57 3 minecraft:desert");
        server.chats();
        server.run("fillbiome 0 -60 0 3 -57 3 minecraft:jungle replace minecraft:desert");
        assert_eq!(server.only_key(), "commands.fillbiome.success.count");
        assert_eq!(
            container_biome(&server, BlockPos::new(0, -60, 0)),
            biome_id("minecraft:jungle")
        );
        // The tag filter: forest is in #is_forest (jungle is not).
        server.run("fillbiome 0 -60 0 3 -57 3 minecraft:forest");
        assert_eq!(server.only_key(), "commands.fillbiome.success.count");
        server.run("fillbiome 0 -60 0 3 -57 3 minecraft:snowy_plains replace #minecraft:is_forest");
        assert_eq!(server.only_key(), "commands.fillbiome.success.count");
        assert_eq!(
            container_biome(&server, BlockPos::new(0, -60, 0)),
            biome_id("minecraft:snowy_plains")
        );
        // A filter that matches nothing makes no changes.
        server.run("fillbiome 0 -60 0 3 -57 3 minecraft:desert replace minecraft:jungle");
        assert_eq!(server.only_key(), "commands.fillbiome.no_changes");
    }

    #[test]
    fn no_changes_and_limits() {
        let mut server = server();
        server.run("fillbiome 0 -60 0 3 -57 3 minecraft:desert");
        server.chats();
        server.run("fillbiome 0 -60 0 3 -57 3 minecraft:desert");
        assert_eq!(server.only_key(), "commands.fillbiome.no_changes");
        // 26.3 quantizes the corners: (0,-64,0)..(28,0,28) is 29*65*29 blocks.
        server.run("fillbiome 0 -64 0 31 0 31 minecraft:desert");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.fillbiome.toobig");
        assert_eq!(args(&chats[0]), ["32768", "54665"]);
        server.run("fillbiome 1000 -60 1000 1003 -57 1003 minecraft:desert");
        assert_eq!(server.only_key(), "argument.pos.unloaded");
    }

    #[test]
    fn resends_biome_packet_and_stays_fresh() {
        use plank_ports::Outbound;
        use plank_protocol::types::VarInt;

        let mut server = server();
        server.run("fillbiome 0 -60 0 3 -57 3 minecraft:desert");
        // The tracking player received a chunks_biomes packet for chunk 0,0.
        let packets: Vec<ChunksBiomes> = server
            .alex
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|packet| match packet {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    (id == plank_protocol::ids::play::clientbound::CHUNKS_BIOMES)
                        .then(|| ChunksBiomes::decode(&mut body).ok())
                        .flatten()
                }
                _ => None,
            })
            .collect();
        assert_eq!(packets.len(), 1, "one biome resend");
        assert_eq!(packets[0].chunks.len(), 1);
        assert_eq!(packets[0].chunks[0].pos, ChunkPos::new(0, 0));
        assert!(!packets[0].chunks[0].buffer.0.is_empty());
        // The chunk is unsaved; its heightmaps are not stale.
        let chunk = server.state.world.chunks.get(ChunkPos::new(0, 0)).unwrap();
        assert!(chunk.is_unsaved(), "the change is saved later");
        assert!(!chunk.heightmaps_stale(), "biomes do not stale heightmaps");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.fillbiome.success.count");
    }
}
