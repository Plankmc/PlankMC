//! The POI record of a chunk arrives with its terrain: whatever happens from the first moment
//! on, the stored tickets are the ones that count, as in vanilla, which reads the record at once.

use plank_game::entity::ai::brain::memory::MemoryId;
use plank_game::entity::mob::kinds::villager::PoiClaim;
use plank_game::entity::mob::kinds::villager::data::profession_id;
use plank_game::village::poi::PoiKind;
use plank_ports::{PoiRecordSave, PoiSave, PoiSectionSave};
use plank_types::BlockPos;

use super::*;

const CHUNK: ChunkPos = ChunkPos::new(0, 0);
const PLACE: BlockPos = BlockPos::new(3, -60, 4);

fn composter() -> u16 {
    plank_data::blocks::default_state("minecraft:composter").unwrap()
}

/// A stored chunk with a composter whose POI record has `free` free tickets.
fn harness(free: i32) -> Harness {
    let h = Harness::new(2, unthrottled());
    let mut chunk = stored_chunk(CHUNK);
    chunk.set_block(3, PLACE.y, 4, composter());
    chunk.mark_saved();
    h.storage
        .script_chunk(key(CHUNK), ChunkLoadResult::Loaded(chunk));
    h.storage.save_poi(
        key(CHUNK),
        PoiSave {
            sections: vec![PoiSectionSave {
                y: PLACE.section().y,
                valid: true,
                records: vec![PoiRecordSave {
                    pos: PLACE,
                    kind: "minecraft:farmer".to_owned(),
                    free_tickets: free,
                }],
            }],
        },
    );
    h.storage.complete_all();
    assert_eq!(stored_tickets(&h), Some(free));
    h
}

/// The free tickets of the composter on disk.
fn stored_tickets(h: &Harness) -> Option<i32> {
    h.storage
        .poi_sections(key(CHUNK))
        .iter()
        .flat_map(|section| &section.records)
        .find(|record| record.pos == PLACE)
        .map(|record| record.free_tickets)
}

/// One game tick; a chunk that became `Ready` is reconciled, as the level tick does.
fn tick(h: &mut Harness) {
    h.tick();
    for transition in h.chunks.take_transitions() {
        if let ChunkTransition::Ready(pos) = transition {
            h.chunks.reconcile_poi(pos);
        }
    }
}

/// The load answers of [`CHUNK`] storage gave so far, taken out of the game's queue.
type Held = Vec<IoCompletion>;

/// Completes the storage requests and delivers everything but the answers for [`CHUNK`].
fn deliver_all_but_held(h: &mut Harness, held: &mut Held) {
    h.storage.complete_all();
    for completion in h.sink.drain() {
        match completion {
            IoCompletion::ChunkLoaded { key: k, .. } if k == key(CHUNK) => held.push(completion),
            other => deliver(h, other),
        }
    }
}

/// Delivers one load answer.
fn deliver(h: &mut Harness, completion: IoCompletion) {
    if let IoCompletion::ChunkLoaded {
        key, result, poi, ..
    } = completion
    {
        let entities = plank_ports::EntityLoadResult::Missing;
        h.chunks
            .on_loaded_with_records(key.pos, result, entities, poi, h.now, true);
    }
}

/// Asks for the chunk and ticks; its answer is still on the way, so nobody sees the terrain.
fn before_the_answer(h: &mut Harness) -> Held {
    let mut held = Held::new();
    h.chunks.add_player(1, CHUNK, h.now);
    for _ in 0..4 {
        tick(h);
        deliver_all_but_held(h, &mut held);
    }
    assert_eq!(held.len(), 1);
    assert!(!h.chunks.is_ready(CHUNK));
    held
}

/// The first moment the terrain is there: its answer was just delivered, nothing ticked.
fn first_moment(h: &mut Harness) {
    for completion in before_the_answer(h) {
        deliver(h, completion);
    }
    assert!(h.chunks.is_ready(CHUNK));
}

/// A villager claims the composter; whether it got the ticket.
fn claim(h: &mut Harness, villager: i32) -> bool {
    h.chunks
        .poi
        .take(
            |kind| kind == PoiKind::Farmer,
            |_, _| true,
            PLACE,
            16,
            villager,
        )
        .is_some()
}

#[test]
fn a_taken_place_is_not_given_away_before_its_record_arrives() {
    let mut h = harness(0);
    first_moment(&mut h);
    let claimed = claim(&mut h, 2);
    tick(&mut h);
    assert_eq!(
        (claimed, h.chunks.poi.free_tickets(PLACE)),
        (false, Some(0)),
        "claimed by a second villager, free tickets afterwards"
    );
}

#[test]
fn a_save_before_the_record_arrives_keeps_the_stored_tickets() {
    let mut h = harness(0);
    first_moment(&mut h);
    tick(&mut h);
    h.save_all();
    h.storage.complete_all();
    assert_eq!(stored_tickets(&h), Some(0));
}

#[test]
fn an_unload_before_the_record_arrives_keeps_the_stored_tickets() {
    let mut h = harness(0);
    first_moment(&mut h);
    h.chunks.remove_player(1, h.now);
    for _ in 0..1000 {
        tick(&mut h);
        h.complete_all();
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    assert_eq!(stored_tickets(&h), Some(0));
}

#[test]
fn a_claim_before_the_record_arrives_is_not_forgotten() {
    let mut h = harness(1);
    let held = before_the_answer(&mut h);
    let early = claim(&mut h, 2);
    for completion in held {
        deliver(&mut h, completion);
    }
    tick(&mut h);
    let late = claim(&mut h, 3);
    assert_eq!(
        (
            u8::from(early) + u8::from(late),
            h.chunks.poi.free_tickets(PLACE)
        ),
        (1, Some(0)),
        "owners of a place with one ticket, free tickets afterwards"
    );
}

#[test]
fn a_block_changed_before_the_record_arrives_is_not_forgotten() {
    let mut h = harness(1);
    first_moment(&mut h);
    let placed = BlockPos::new(5, PLACE.y, 4);
    let air = plank_data::blocks::default_state("minecraft:air").unwrap();
    // The composter is broken and another one placed.
    for (pos, old, new) in [(PLACE, composter(), air), (placed, air, composter())] {
        let x = usize::try_from(pos.x).unwrap();
        let chunk = h.chunks.get_mut(CHUNK).unwrap();
        chunk.set_block(x, pos.y, 4, new);
        h.chunks.poi.on_block_changed(pos, old, new);
    }
    tick(&mut h);
    assert_eq!(
        (h.chunks.poi.get_type(PLACE), h.chunks.poi.get_type(placed)),
        (None, Some(PoiKind::Farmer)),
        "the broken and the placed composter"
    );
}

#[test]
fn a_record_that_arrives_after_the_unload_is_not_put_in_the_index() {
    let mut h = harness(0);
    let mut held = Held::new();
    h.chunks.add_player(1, CHUNK, h.now);
    tick(&mut h);
    h.chunks.remove_player(1, h.now);
    for _ in 0..1000 {
        tick(&mut h);
        deliver_all_but_held(&mut h, &mut held);
    }
    assert_eq!(held.len(), 1);
    for completion in held {
        deliver(&mut h, completion);
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    assert_eq!(
        (
            h.chunks.poi.is_chunk_loaded(CHUNK),
            h.chunks.poi.get_type(PLACE)
        ),
        (false, None)
    );
}

/// One request and one answer per chunk: the record costs no second round trip.
#[test]
fn a_chunk_and_its_record_are_one_request() {
    let mut h = harness(0);
    h.storage.clear_requests();
    h.chunks.add_player(1, CHUNK, h.now);
    tick(&mut h);
    let asked = h.storage.requests();
    assert!(
        asked.iter().all(|r| matches!(r, Request::LoadChunk(_))),
        "{asked:?}"
    );
    h.storage.complete_all();
    assert_eq!(h.sink.len(), asked.len(), "one answer per request");
}

/// What a dead villager of `profession` gives back.
fn claim_of(profession: &str) -> PoiClaim {
    PoiClaim {
        pos: PLACE,
        memory: MemoryId::JobSite,
        profession: profession_id(profession).unwrap(),
        villager: 1,
    }
}

/// A villager dies, the world is saved and loaded again: the place is free.
#[test]
fn a_place_given_back_is_free_after_a_save_and_a_reload() {
    let mut h = harness(0);
    first_moment(&mut h);
    tick(&mut h);
    h.chunks.release_poi(claim_of("farmer"));
    assert_eq!(h.chunks.poi.free_tickets(PLACE), Some(1));
    h.save_all();
    h.storage.complete_all();
    assert_eq!(stored_tickets(&h), Some(1));

    let mut reload = Harness::new(2, unthrottled());
    reload.sink = h.sink.clone();
    reload.storage = h.storage;
    first_moment(&mut reload);
    assert_eq!(reload.chunks.poi.free_tickets(PLACE), Some(1));
}

/// The place lies in a chunk that is not loaded: the chunk is read once, the ticket is free on
/// disk, and the chunk is not kept. A place of another profession stays taken.
#[test]
fn a_place_in_an_unloaded_chunk_is_given_back_on_disk() {
    for (profession, left) in [("farmer", 1), ("librarian", 0)] {
        let mut h = harness(0);
        h.chunks.release_poi(claim_of(profession));
        for _ in 0..4 {
            tick(&mut h);
            h.complete_all();
        }
        assert_eq!(h.loads(), [CHUNK], "one read");
        assert_eq!(h.chunks.loaded_count(), 0);
        assert!(!h.chunks.poi.is_chunk_loaded(CHUNK));
        assert_eq!(stored_tickets(&h), Some(left), "{profession}");
    }
}

/// The chunk is on its way already when the place is given back.
#[test]
fn a_place_in_a_chunk_that_is_loading_is_given_back_when_it_is_there() {
    let mut h = harness(0);
    let held = before_the_answer(&mut h);
    h.chunks.release_poi(claim_of("farmer"));
    for completion in held {
        deliver(&mut h, completion);
    }
    assert_eq!(h.chunks.poi.free_tickets(PLACE), Some(1));
    assert_eq!(h.loads().iter().filter(|pos| **pos == CHUNK).count(), 1);
}

/// `/save-all` stores a ticket taken in a chunk whose blocks did not change: who copies the
/// world after it gets the ticket too.
#[test]
fn save_all_command_stores_the_tickets_of_an_unchanged_chunk() {
    let mut h = harness(1);
    first_moment(&mut h);
    tick(&mut h);
    // Whatever the load left to save is stored before the claim.
    h.save_dirty_at(1);
    h.storage.complete_all();
    assert!(claim(&mut h, 1));
    let saved = h.save_dirty_at(1);
    h.storage.complete_all();
    assert!(!saved.contains(&CHUNK), "the chunk itself is unchanged");
    assert_eq!(stored_tickets(&h), Some(0));
}

/// Between the answer of the one read and the next tick somebody asks for the chunk (a
/// teleport, a portal): the load sees the place free.
#[test]
fn a_load_between_two_ticks_sees_the_place_given_back() {
    let mut h = harness(0);
    h.chunks.release_poi(claim_of("farmer"));
    tick(&mut h);
    h.complete_all();
    assert_eq!(h.chunks.loaded_count(), 0, "read and dropped");

    h.chunks.add_player(1, CHUNK, h.now);
    h.chunks.issue_loads_now(&h.storage);
    h.complete_all();
    assert!(h.chunks.is_ready(CHUNK));
    assert_eq!(h.chunks.poi.free_tickets(PLACE), Some(1));
}

/// A leaked ticket in an eligible (old Plank) world still waits until every chunk
/// within the villagers' POI search range is loaded: until then a holder may sit in
/// one of the unloaded chunks, and freeing the ticket would hand the workstation to
/// a competitor. Once the neighbourhood is loaded and no holder is found, it frees.
#[test]
fn a_leaked_ticket_waits_for_its_neighbouring_chunks() {
    let mut h = harness(0);
    // The composter's chunk answers at once; its neighbours are only asked for, so
    // they are still generating when the ticket would first be considered.
    h.chunks.add_player(1, CHUNK, h.now);
    h.chunks.issue_loads_now(&h.storage);
    h.complete_all();
    assert!(h.chunks.is_ready(CHUNK));
    h.chunks.poi.set_poi_repair_eligible(true);
    h.chunks.reconcile_poi(CHUNK);
    assert!(
        h.chunks.take_ready_poi_reconcile().is_empty(),
        "the neighbouring chunks are not loaded yet: deferred"
    );
    assert_eq!(h.chunks.poi.free_tickets(PLACE), Some(0));
    // The player's loaded square (view distance 2 plus its margin) covers the range.
    for _ in 0..80 {
        tick(&mut h);
        h.complete_all();
        let loaded = (-3..=3).all(|dx| {
            (-3..=3).all(|dz| h.chunks.is_ready(ChunkPos::new(CHUNK.x + dx, CHUNK.z + dz)))
        });
        if loaded {
            break;
        }
    }
    assert!(
        (-3..=3).all(|dx| {
            (-3..=3).all(|dz| h.chunks.is_ready(ChunkPos::new(CHUNK.x + dx, CHUNK.z + dz)))
        }),
        "the whole search range loaded"
    );
    let ready = h.chunks.take_ready_poi_reconcile();
    assert!(ready.contains(&CHUNK), "the chunk is due now: {ready:?}");
    h.chunks.reconcile_poi_holders(CHUNK, &[]);
    assert_eq!(h.chunks.poi.free_tickets(PLACE), Some(1));
    assert!(h.chunks.poi.poi_repair_done_pending());
}

/// The chunk was only queued when the place was given back, and its player left before the
/// load went out: the chunk is read for the place all the same.
#[test]
fn a_place_in_a_chunk_nobody_waits_for_any_more_is_given_back() {
    let mut h = harness(0);
    h.chunks.add_player(1, CHUNK, h.now);
    h.chunks.release_poi(claim_of("farmer"));
    h.chunks.remove_player(1, h.now);
    for _ in 0..4 {
        tick(&mut h);
        h.complete_all();
    }
    assert_eq!(h.loads(), [CHUNK], "one read");
    assert_eq!(h.chunks.loaded_count(), 0);
    assert_eq!(stored_tickets(&h), Some(1));
}
