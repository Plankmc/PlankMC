//! Light in the game loop: the lighting step on trusted chunks, the save policy of D36, and
//! `light_update` broadcasts (border players only, before the block updates).

use std::collections::HashMap;
use std::time::Instant;

use plank_data::blocks::default_state;
use plank_data::dimension::{DimensionType, dimension_type};
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_ports::{JoinRequest, LevelId, Outbound, SaveIntent, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{self, ChunkBatchReceived, LightUpdate};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};
use plank_world::light::{LightEngine, SectionBits};
use plank_world::{Chunk, ChunkLight, LightNibble, LightOrigin};

use super::super::chunks::{ChunkHolder, ChunkManager, HolderState, Persistence};
use super::super::tests::{Recorder, pump, state_full, state_with, test_ports};
use super::super::{Inbound, ServerState};
use super::{LightSettings, is_border_chunk, light_in_order};
use crate::StorageTuning;

fn overworld() -> &'static DimensionType {
    plank_mojang::testing::install_registries().expect("official server jar");
    dimension_type("minecraft:overworld").unwrap()
}

fn glowstone() -> u16 {
    default_state("minecraft:glowstone").unwrap()
}

/// Block light at a world position of `chunk` (overworld).
fn block_level(chunk: &Chunk, x: i32, y: i32, z: i32) -> u8 {
    let light_index = usize::try_from((y + 64) / 16 + 1).unwrap();
    let local = usize::try_from((x & 15) | ((z & 15) << 4) | ((y & 15) << 8)).unwrap();
    chunk.light().block()[light_index].level(local)
}

fn with_origin(chunk: &mut Chunk, origin: LightOrigin) {
    let light = chunk.take_light();
    chunk.put_light(light.with_origin(origin));
}

/// Adds a `Ready` holder for `chunk`.
fn add_ready(chunks: &mut ChunkManager, chunk: Chunk, lit: bool) {
    let pos = chunk.pos();
    let mut holder = ChunkHolder::queued(1);
    holder.state = HolderState::Ready {
        chunk: Box::new(chunk),
        persistence: Persistence::Persistent,
        intent: SaveIntent::Update,
    };
    holder.light.lit = lit;
    chunks.holders.insert(pos, holder);
}

/// Chunk A (0, 0) with glowstone against its +X edge, and chunk B (1, 0), air but for one
/// stone in its far corner (so its lowest sections have light data), whose light was trusted
/// from disk but computed without A (as if A's glowstone was placed while B was unloaded): B
/// lacks A's light. Returns A lit together with B, stale B, and B as it is when lit with A.
fn stale_neighbour() -> (Chunk, Chunk, Chunk) {
    let dimension = overworld();
    let a_pos = ChunkPos::new(0, 0);
    let b_pos = ChunkPos::new(1, 0);
    let mut a = Chunk::empty(a_pos, dimension, 0);
    a.set_block(15, -60, 8, glowstone());
    let mut b = Chunk::empty(b_pos, dimension, 0);
    b.set_block(15, -64, 15, default_state("minecraft:stone").unwrap());
    let mut engine = LightEngine::new();

    let mut both = HashMap::from([(a_pos, a.clone()), (b_pos, b.clone())]);
    light_in_order(&mut engine, &mut both, dimension, &[a_pos, b_pos]);
    let mut alone = HashMap::from([(b_pos, b)]);
    light_in_order(&mut engine, &mut alone, dimension, &[b_pos]);

    let reference = both.remove(&b_pos).unwrap();
    let mut stale = alone.remove(&b_pos).unwrap();
    with_origin(&mut stale, LightOrigin::Trusted);
    stale.mark_saved();
    let mut lit_a = both.remove(&a_pos).unwrap();
    lit_a.mark_saved();
    (lit_a, stale, reference)
}

fn manager(settings: LightSettings) -> ChunkManager {
    let mut chunks = ChunkManager::new(
        LevelId::OVERWORLD,
        overworld(),
        2,
        &StorageTuning::default(),
    );
    chunks.set_light_settings(settings);
    chunks
}

/// The creature pass of a generated chunk reads its light, so it waits until the chunk
/// and its eight neighbours are lit: a neighbour lit later still writes its light into
/// this chunk, and running the pass before that would make the spawns depend on which
/// neighbour was lit first.
#[test]
fn generation_spawn_waits_for_the_last_neighbour_to_be_lit() {
    let mut chunks = manager(LightSettings::default());
    let centre = ChunkPos::new(0, 0);
    let east = ChunkPos::new(1, 0);
    for dz in -1..=1 {
        for dx in -1..=1 {
            let pos = ChunkPos::new(dx, dz);
            add_ready(&mut chunks, Chunk::empty(pos, overworld(), 0), pos != east);
        }
    }
    chunks
        .holders
        .get_mut(&centre)
        .unwrap()
        .generation_spawn_pending = true;
    assert!(
        !chunks.take_generation_spawn(centre),
        "the east neighbour is ready but not lit yet"
    );
    chunks.queue_lighting(east);
    assert_eq!(chunks.run_lighting(), 1);
    assert!(chunks.is_lit(east));
    assert!(chunks.take_generation_spawn(centre));
    assert!(!chunks.take_generation_spawn(centre));
}

#[test]
fn trusted_chunk_gets_edge_checks() {
    let (a, stale, reference) = stale_neighbour();
    assert_eq!(block_level(&stale, 16, -60, 8), 0);
    assert_eq!(block_level(&reference, 16, -60, 8), 14);

    let mut chunks = manager(LightSettings::UNTRUSTED);
    let b_pos = stale.pos();
    add_ready(&mut chunks, a, true);
    add_ready(&mut chunks, stale, false);
    chunks.queue_lighting(b_pos);
    assert_eq!(chunks.run_lighting(), 1);
    assert!(chunks.is_lit(b_pos));

    // The edge checks pulled A's light into B.
    let b = chunks.get(b_pos).unwrap();
    for x in [16, 17, 20, 28] {
        assert_eq!(
            block_level(b, x, -60, 8),
            block_level(&reference, x, -60, 8),
            "x {x}"
        );
    }
    assert_eq!(block_level(b, 20, -60, 8), 10);
    assert_eq!(b.light().block(), reference.light().block());
    // Paper's light was changed: it is no longer trusted and must be saved again (D36).
    assert_eq!(b.light().origin(), LightOrigin::Computed);
    assert!(b.is_unsaved());
    assert!(chunks.lighting.changed.contains(&b_pos));
    let holder = &chunks.holders[&b_pos];
    assert!(!holder.light.block.is_empty());
}

#[test]
fn a_trusted_chunk_that_needs_nothing_stays_trusted_and_saved() {
    let (a, _, reference) = stale_neighbour();
    let mut correct = reference;
    with_origin(&mut correct, LightOrigin::Trusted);
    correct.mark_saved();
    let b_pos = correct.pos();
    let mut chunks = manager(LightSettings::default());
    add_ready(&mut chunks, a, true);
    add_ready(&mut chunks, correct, false);
    chunks.queue_lighting(b_pos);
    chunks.run_lighting();
    let b = chunks.get(b_pos).unwrap();
    assert_eq!(b.light().origin(), LightOrigin::Trusted);
    assert!(!b.is_unsaved());
    assert!(chunks.lighting.changed.is_empty());
}

/// Trusted light at the edge of the loaded area that came from a chunk which is not loaded
/// stays as it is: the missing chunk is unknown, not dark.
#[test]
fn a_trusted_chunk_lit_with_absent_neighbours_stays_trusted_and_saved() {
    let dimension = overworld();
    // Glowstone in the corner of (0, 0) that touches (1, 0) and (0, 1); the corners of the
    // face between (1, 0) and (1, 1) are lit from x = 15.
    let order = [
        ChunkPos::new(0, 0),
        ChunkPos::new(0, 1),
        ChunkPos::new(1, 0),
        ChunkPos::new(1, 1),
    ];
    let mut all: HashMap<ChunkPos, Chunk> = order
        .iter()
        .map(|&pos| (pos, Chunk::empty(pos, dimension, 0)))
        .collect();
    if let Some(corner) = all.get_mut(&order[0]) {
        corner.set_block(15, -60, 15, glowstone());
    }
    light_in_order(&mut LightEngine::new(), &mut all, dimension, &order);

    // Only the chunks at x = 1 are loaded; (1, 1) is lit, (1, 0) comes with trusted light.
    let b_pos = ChunkPos::new(1, 0);
    let n_pos = ChunkPos::new(1, 1);
    let mut b = all.remove(&b_pos).unwrap();
    assert_eq!(block_level(&b, 16, -60, 15), 14);
    with_origin(&mut b, LightOrigin::Trusted);
    b.mark_saved();
    let mut n = all.remove(&n_pos).unwrap();
    with_origin(&mut n, LightOrigin::Trusted);
    n.mark_saved();
    let (b_light, n_light) = (b.light().clone(), n.light().clone());

    let mut chunks = manager(LightSettings::default());
    add_ready(&mut chunks, n, true);
    add_ready(&mut chunks, b, false);
    chunks.queue_lighting(b_pos);
    assert_eq!(chunks.run_lighting(), 1);
    for (pos, light) in [(b_pos, b_light), (n_pos, n_light)] {
        let chunk = chunks.get(pos).unwrap();
        assert_eq!(chunk.light(), &light, "light of {pos}");
        assert_eq!(chunk.light().origin(), LightOrigin::Trusted, "{pos}");
        assert!(!chunk.is_unsaved(), "{pos}");
    }
    assert!(chunks.lighting.changed.is_empty());
}

/// A light pass that clears a trusted chunk's light and puts it back reports its sections for
/// `light_update` (as Starlight does) but leaves it trusted and saved.
#[test]
fn light_written_and_restored_keeps_a_trusted_chunk_trusted_and_saved() {
    let dimension = overworld();
    let a_pos = ChunkPos::new(0, 0);
    let b_pos = ChunkPos::new(1, 0);
    let mut a = Chunk::empty(a_pos, dimension, 0);
    a.set_block(15, -60, 8, glowstone());
    let mut both = HashMap::from([(a_pos, a), (b_pos, Chunk::empty(b_pos, dimension, 0))]);
    light_in_order(
        &mut LightEngine::new(),
        &mut both,
        dimension,
        &[a_pos, b_pos],
    );

    for settings in [LightSettings::UNTRUSTED, LightSettings::default()] {
        let mut chunks = manager(settings);
        for pos in [a_pos, b_pos] {
            let mut chunk = both[&pos].clone();
            with_origin(&mut chunk, LightOrigin::Trusted);
            chunk.mark_saved();
            add_ready(&mut chunks, chunk, true);
        }
        // The glowstone checked again (its block did not change).
        let glowstone_pos = BlockPos::new(15, -60, 8);
        super::pass(
            &mut chunks,
            vec![plank_game::world::events::LightWork::CheckBlock(
                glowstone_pos,
            )],
        );
        for pos in [a_pos, b_pos] {
            let chunk = chunks.get(pos).unwrap();
            assert_eq!(chunk.light().block(), both[&pos].light().block(), "{pos}");
            assert_eq!(chunk.light().origin(), LightOrigin::Trusted, "{pos}");
            assert!(!chunk.is_unsaved(), "{pos}");
            assert!(chunks.lighting.changed.contains(&pos), "{pos}");
            assert!(!chunks.holders[&pos].light.block.is_empty(), "{pos}");
        }
    }
}

#[test]
fn write_trusted_marks_computed_light_trusted_and_unsaved() {
    let settings = LightSettings {
        chunks_per_tick: 32,
        write_trusted: true,
    };
    // Edge checks that change a trusted chunk keep it trusted, and it is saved again.
    let (a, stale, _) = stale_neighbour();
    let b_pos = stale.pos();
    let mut chunks = manager(settings);
    add_ready(&mut chunks, a, true);
    add_ready(&mut chunks, stale, false);
    chunks.queue_lighting(b_pos);
    chunks.run_lighting();
    let b = chunks.get(b_pos).unwrap();
    assert_eq!(b.light().origin(), LightOrigin::Trusted);
    assert!(b.is_unsaved());

    // A chunk lit from scratch becomes trusted.
    let fresh = ChunkPos::new(5, 5);
    let mut chunk = Chunk::empty(fresh, overworld(), 0);
    chunk.set_block(3, -60, 3, glowstone());
    chunk.mark_saved();
    add_ready(&mut chunks, chunk, false);
    chunks.queue_lighting(fresh);
    chunks.run_lighting();
    let chunk = chunks.get(fresh).unwrap();
    assert_eq!(chunk.light().origin(), LightOrigin::Trusted);
    assert!(chunk.is_unsaved());
    assert_eq!(block_level(chunk, 83, -60, 83), 15);

    // Without write-trusted, a chunk lit from scratch stays computed and saved.
    let mut chunks = manager(LightSettings::UNTRUSTED);
    let mut chunk = Chunk::empty(fresh, overworld(), 0);
    chunk.set_block(3, -60, 3, glowstone());
    chunk.mark_saved();
    add_ready(&mut chunks, chunk, false);
    chunks.queue_lighting(fresh);
    chunks.run_lighting();
    let chunk = chunks.get(fresh).unwrap();
    assert_eq!(chunk.light().origin(), LightOrigin::Computed);
    assert!(!chunk.is_unsaved());
    assert_eq!(block_level(chunk, 83, -60, 83), 15);
}

#[test]
fn the_light_pass_runs_block_changes_of_lit_chunks_only() {
    let mut chunks = manager(LightSettings::default());
    let lit = ChunkPos::new(0, 0);
    let unlit = ChunkPos::new(3, 0);
    add_ready(&mut chunks, Chunk::empty(lit, overworld(), 0), false);
    add_ready(&mut chunks, Chunk::empty(unlit, overworld(), 0), false);
    chunks.queue_lighting(lit);
    chunks.run_lighting();
    chunks.lighting.changed.clear();

    let mut work = Vec::new();
    for (pos, chunk_pos) in [
        (BlockPos::new(8, -60, 8), lit),
        (BlockPos::new(56, -60, 8), unlit),
    ] {
        let chunk = chunks.get_mut(chunk_pos).unwrap();
        let write = chunk
            .set_block_state(8, pos.y, 8, glowstone())
            .expect("written");
        if let Some(empty) = write.emptiness {
            work.push(plank_game::world::events::LightWork::SectionEmptiness {
                section: pos.section(),
                empty,
            });
        }
        assert!(write.light_changed);
        work.push(plank_game::world::events::LightWork::CheckBlock(pos));
    }
    super::pass(&mut chunks, work);
    assert_eq!(block_level(chunks.get(lit).unwrap(), 8, -60, 8), 15);
    assert_eq!(block_level(chunks.get(lit).unwrap(), 12, -60, 8), 11);
    assert!(chunks.lighting.changed.contains(&lit));
    // The unlit chunk is left to its lighting step.
    assert_eq!(block_level(chunks.get(unlit).unwrap(), 56, -60, 8), 0);
    assert!(!chunks.lighting.changed.contains(&unlit));
}

#[test]
fn border_chunks_have_an_unsent_neighbour() {
    let sent = |pos: ChunkPos| pos.x.abs() <= 2 && pos.z.abs() <= 2;
    assert!(!is_border_chunk(ChunkPos::new(0, 0), sent));
    assert!(!is_border_chunk(ChunkPos::new(1, -1), sent));
    assert!(is_border_chunk(ChunkPos::new(2, 0), sent));
    assert!(is_border_chunk(ChunkPos::new(-2, 2), sent));
    // A chunk that was not sent is never a border chunk.
    assert!(!is_border_chunk(ChunkPos::new(3, 0), sent));
}

#[test]
fn light_update_carries_only_the_flagged_sections() {
    let mut chunk = Chunk::empty(ChunkPos::new(-2, 7), overworld(), 0);
    let mut block = vec![LightNibble::Uninit; 26];
    block[3] = LightNibble::Init(plank_world::LightLayer::filled(4));
    chunk.set_light(ChunkLight::new(
        LightOrigin::Computed,
        vec![LightNibble::Null; 26],
        block,
    ));
    let mut block_bits = SectionBits::default();
    block_bits.insert(3);
    block_bits.insert(5);
    let packet = super::light_update(&chunk, &SectionBits::default(), &block_bits);
    assert_eq!((packet.x.0, packet.z.0), (-2, 7));
    assert!(packet.light.block_mask.get(3));
    assert!(packet.light.empty_block_mask.get(5));
    assert!(!packet.light.empty_block_mask.get(4));
    assert!(packet.light.sky_mask.is_empty() && packet.light.empty_sky_mask.is_empty());
}

// ---------------------------------------------------------------------------------------------
// Through the game loop
// ---------------------------------------------------------------------------------------------

fn info() -> WorldInfo {
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

/// A server (view distance 2) with one player (connection 1) who acknowledged every batch
/// until the whole view was sent.
fn full_view() -> (ServerState, Recorder) {
    let (mut state, storage, channel) = state_with(2, |_| {}, info());
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    for _ in 0..60 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::ChunkBatchReceived(ChunkBatchReceived {
                    desired_chunks_per_tick: 64.0,
                }),
            },
            Instant::now(),
        );
    }
    let player = &state.players[&1];
    assert!(player.is_chunk_sent(ChunkPos::new(3, 0)));
    assert!(!player.is_chunk_sent(ChunkPos::new(4, 0)));
    recorder.0.lock().unwrap().clear();
    (state, recorder)
}

/// Packets sent since the last clear, as (id, body).
fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

/// The chunks of the `light_update` packets in `sent`, in order.
fn light_chunks(sent: &[(i32, Vec<u8>)]) -> Vec<ChunkPos> {
    sent.iter()
        .filter(|(id, _)| *id == cb::LIGHT_UPDATE)
        .map(|(_, body)| {
            let mut input: &[u8] = body;
            let packet = LightUpdate::decode(&mut input).unwrap();
            ChunkPos::new(packet.x.0, packet.z.0)
        })
        .collect()
}

fn place(state: &mut ServerState, pos: BlockPos, block: u16) {
    assert!(
        state
            .level_blocks()
            .set_block_default(pos, block, UpdateFlags::ALL)
    );
}

#[test]
fn border_players_only() {
    let (mut state, recorder) = full_view();
    // An interior edit: the chunks whose light changes (-1..=1 around the origin) all have
    // their 8 neighbours sent, so the client relights them itself (E6).
    place(&mut state, BlockPos::new(8, -60, 8), glowstone());
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    let sent = packets(&recorder);
    assert!(sent.iter().any(|(id, _)| *id == cb::BLOCK_UPDATE));
    assert_eq!(light_chunks(&sent), [] as [ChunkPos; 0]);
    recorder.0.lock().unwrap().clear();

    // An edit in the border chunk (3, 0): its light reaches chunks 2..=4 along X and -1..=1
    // along Z. Only the sent border chunks get a packet; (2, 0) is interior and (4, 0) was
    // never sent.
    place(&mut state, BlockPos::new(56, -60, 8), glowstone());
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    let chunks = light_chunks(&packets(&recorder));
    assert!(chunks.contains(&ChunkPos::new(3, 0)), "{chunks:?}");
    assert!(chunks.contains(&ChunkPos::new(3, 1)), "{chunks:?}");
    assert!(!chunks.contains(&ChunkPos::new(2, 0)), "{chunks:?}");
    assert!(!chunks.contains(&ChunkPos::new(4, 0)), "{chunks:?}");
    let player = &state.players[&1];
    for pos in &chunks {
        assert!(is_border_chunk(*pos, |c| player.is_chunk_sent(c)), "{pos}");
    }
    // One packet per chunk and broadcast.
    let mut unique = chunks.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), chunks.len());
}

#[test]
fn light_before_block_updates_in_broadcast() {
    let (mut state, recorder) = full_view();
    // Tick 1 broadcasts the glowstone's block update and computes its light (step 6d).
    place(&mut state, BlockPos::new(56, -60, 8), glowstone());
    state.tick(Instant::now());
    let first = packets(&recorder);
    assert!(first.iter().any(|(id, _)| *id == cb::BLOCK_UPDATE));
    assert_eq!(light_chunks(&first), [] as [ChunkPos; 0]);
    recorder.0.lock().unwrap().clear();

    // Tick 2: the light of the first edit, then the block update of a second one in the same
    // chunk.
    let stone = default_state("minecraft:stone").unwrap();
    place(&mut state, BlockPos::new(60, -50, 12), stone);
    state.tick(Instant::now());
    let sent: Vec<(i32, Vec<u8>)> = packets(&recorder)
        .into_iter()
        .filter(|(id, _)| [cb::LIGHT_UPDATE, cb::BLOCK_UPDATE].contains(id))
        .collect();
    let ids: Vec<i32> = sent.iter().map(|(id, _)| *id).collect();
    let last_light = ids.iter().rposition(|id| *id == cb::LIGHT_UPDATE);
    let first_block = ids.iter().position(|id| *id == cb::BLOCK_UPDATE);
    assert!(
        matches!((last_light, first_block), (Some(l), Some(b)) if l < b),
        "{ids:?}"
    );
    assert!(light_chunks(&sent).contains(&ChunkPos::new(3, 0)));
}

/// `plank.toml`'s `[light]` table, carried by the server settings, reaches the chunk manager.
#[test]
fn light_settings_reach_the_chunk_manager() {
    let settings = LightSettings {
        chunks_per_tick: 7,
        write_trusted: true,
    };
    let (state, _storage, _channel) = state_full(
        2,
        |_| {},
        info(),
        |server| server.light = settings,
        test_ports(),
    );
    assert_eq!(state.world.chunks.light_settings(), settings);
    let (state, _storage, _channel) = state_with(2, |_| {}, info());
    assert_eq!(
        state.world.chunks.light_settings(),
        LightSettings::default()
    );
}

/// A light pass over block changes that leave a chunk's light as it was (glowstone replaced
/// and put back within one tick, like a redstone lamp switched off and on): with
/// `write-trusted` the chunk is trusted again afterwards and saved again, since its light
/// matches its blocks; without it, the block change left it computed and nothing changes.
#[test]
fn block_changes_that_restore_the_light_leave_the_chunk_trusted() {
    let dimension = overworld();
    let pos = ChunkPos::new(0, 0);
    let mut chunk = Chunk::empty(pos, dimension, 0);
    chunk.set_block(8, -60, 8, glowstone());
    let mut lit = HashMap::from([(pos, chunk)]);
    light_in_order(&mut LightEngine::new(), &mut lit, dimension, &[pos]);
    let lit = lit.remove(&pos).unwrap();
    let glowstone_pos = BlockPos::new(8, -60, 8);
    let stone = default_state("minecraft:stone").unwrap();

    for (settings, origin, unsaved) in [
        (LightSettings::default(), LightOrigin::Trusted, true),
        (LightSettings::UNTRUSTED, LightOrigin::Computed, false),
    ] {
        let mut chunks = manager(settings);
        let mut chunk = lit.clone();
        with_origin(&mut chunk, LightOrigin::Trusted);
        add_ready(&mut chunks, chunk, true);
        let chunk = chunks.get_mut(pos).unwrap();
        for state in [stone, glowstone()] {
            assert!(
                chunk
                    .set_block_state(8, -60, 8, state)
                    .unwrap()
                    .light_changed
            );
        }
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
        // Saved before the pass (with the light it held, as computed light).
        chunk.mark_saved();
        super::pass(
            &mut chunks,
            vec![
                plank_game::world::events::LightWork::CheckBlock(glowstone_pos),
                plank_game::world::events::LightWork::CheckBlock(glowstone_pos),
            ],
        );
        let chunk = chunks.get(pos).unwrap();
        assert_eq!(chunk.light().block(), lit.light().block(), "{settings:?}");
        assert_eq!(chunk.light().origin(), origin, "{settings:?}");
        assert_eq!(chunk.is_unsaved(), unsaved, "{settings:?}");
    }
}

fn block_state(name: &str, properties: &[(&str, &str)]) -> u16 {
    plank_data::blocks::block(name)
        .unwrap()
        .state_with(properties)
        .unwrap()
}

/// The world lab's `observer-clock` scenario through the game loop (M9 close): observer A at
/// (0, -60, 16) faces east, observer B, placed with updates at (1, -60, 16), faces west, and
/// each powers a redstone lamp behind it. The observers flip without light work, and every
/// few ticks lamp A's off tick runs just before observer A pulses again, so the lamp goes off
/// and back on within one tick and its light ends up as it was. With `write-trusted` both
/// chunks stay trusted after every tick, so their light is saved like Paper's.
#[test]
fn an_observer_clock_keeps_its_chunks_trusted() {
    let (mut state, _recorder) = full_view();
    let lamp = block_state("minecraft:redstone_lamp", &[("lit", "false")]);
    let observer = |facing| {
        block_state(
            "minecraft:observer",
            &[("facing", facing), ("powered", "false")],
        )
    };
    let clock = ChunkPos::new(0, 1);
    let lamp_a = ChunkPos::new(-1, 1);
    {
        // The scenario's strict builds: no neighbour updates.
        let mut blocks = state.level_blocks();
        for (pos, block) in [
            (BlockPos::new(0, -60, 16), observer("east")),
            (BlockPos::new(-1, -60, 16), lamp),
            (BlockPos::new(2, -60, 16), lamp),
        ] {
            assert!(blocks.set_block_default(pos, block, UpdateFlags::CLIENTS));
        }
    }
    state.tick(Instant::now());
    for pos in [clock, lamp_a] {
        assert!(state.world.chunks.is_block_ticking(pos), "{pos}");
    }
    assert!(state.level_blocks().set_block_default(
        BlockPos::new(1, -60, 16),
        observer("west"),
        UpdateFlags::ALL
    ));
    let mut observer_flips = 0;
    let mut last = 0;
    for step in 1..=21 {
        state.tick(Instant::now());
        let observers = state.world.chunks.get(clock).unwrap();
        let now = observers.block(0, -60, 0);
        observer_flips += usize::from(now != last && step > 1);
        last = now;
        for pos in [clock, lamp_a] {
            let chunk = state.world.chunks.get(pos).unwrap();
            assert_eq!(
                chunk.light().origin(),
                LightOrigin::Trusted,
                "{pos} after step {step}"
            );
        }
    }
    // Observer A flips at steps 2, 4, 8, 10, 14, 16 and 20.
    assert!(observer_flips >= 6, "the clock runs: {observer_flips}");
    let lit = |pos: ChunkPos, x: usize| {
        let state = state.world.chunks.get(pos).unwrap().block(x, -60, 0);
        plank_data::blocks::property_of(state, "lit")
    };
    assert_eq!(
        (lit(lamp_a, 15), lit(clock, 2)),
        (Some("true"), Some("true"))
    );
    assert_eq!(
        block_level(state.world.chunks.get(lamp_a).unwrap(), -2, -60, 16),
        14
    );
}
