//! The POI record of a chunk arrives later than its terrain: whatever happens in between, the
//! stored tickets are the ones that count, as in vanilla, which reads the record at once.

use plank_game::village::poi::PoiKind;
use plank_ports::{PoiLoadResult, PoiRecordSave, PoiSave, PoiSectionSave};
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

/// The POI answers storage gave so far, taken out of the game's queue.
type Held = Vec<(ChunkKey, PoiLoadResult)>;

/// Completes the storage requests and delivers everything but the POI answers.
fn deliver_all_but_poi(h: &mut Harness, held: &mut Held) {
    h.storage.complete_all();
    for completion in h.sink.drain() {
        match completion {
            IoCompletion::ChunkLoaded { key, result, .. } => {
                h.chunks.on_loaded(key.pos, result, h.now);
            }
            IoCompletion::PoiLoaded { key, result } => held.push((key, result)),
            _ => {}
        }
    }
}

/// Delivers the POI answers.
fn deliver_poi(h: &mut Harness, held: Held) {
    for (key, result) in held {
        h.chunks.on_poi_loaded(key.pos, result);
    }
}

/// Loads the chunk and ticks; its POI answer is still on the way.
fn terrain_before_poi(h: &mut Harness) -> Held {
    let mut held = Held::new();
    h.chunks.add_player(1, CHUNK, h.now);
    for _ in 0..3 {
        tick(h);
        deliver_all_but_poi(h, &mut held);
    }
    tick(h);
    assert!(held.iter().any(|(k, _)| *k == key(CHUNK)));
    held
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
    let held = terrain_before_poi(&mut h);
    let claimed = claim(&mut h, 2);
    deliver_poi(&mut h, held);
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
    let held = terrain_before_poi(&mut h);
    h.save_all();
    h.storage.complete_all();
    drop(held);
    assert_eq!(stored_tickets(&h), Some(0));
}

#[test]
fn an_unload_before_the_record_arrives_keeps_the_stored_tickets() {
    let mut h = harness(0);
    let mut held = terrain_before_poi(&mut h);
    h.chunks.remove_player(1, h.now);
    for _ in 0..1000 {
        tick(&mut h);
        deliver_all_but_poi(&mut h, &mut held);
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    assert_eq!(stored_tickets(&h), Some(0));
}

#[test]
fn a_claim_before_the_record_arrives_is_not_forgotten() {
    let mut h = harness(1);
    let held = terrain_before_poi(&mut h);
    let early = claim(&mut h, 2);
    deliver_poi(&mut h, held);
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
    let held = terrain_before_poi(&mut h);
    let placed = BlockPos::new(5, PLACE.y, 4);
    let air = plank_data::blocks::default_state("minecraft:air").unwrap();
    // The composter is broken and another one placed, if the chunk can be edited already.
    let edited = h.chunks.is_ready(CHUNK);
    if edited {
        for (pos, old, new) in [(PLACE, composter(), air), (placed, air, composter())] {
            let x = usize::try_from(pos.x).unwrap();
            let chunk = h.chunks.get_mut(CHUNK).unwrap();
            chunk.set_block(x, pos.y, 4, new);
            h.chunks.poi.on_block_changed(pos, old, new);
        }
    }
    deliver_poi(&mut h, held);
    tick(&mut h);
    let wanted = if edited {
        (None, Some(PoiKind::Farmer))
    } else {
        (Some(PoiKind::Farmer), None)
    };
    assert_eq!(
        (h.chunks.poi.get_type(PLACE), h.chunks.poi.get_type(placed)),
        wanted,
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
        deliver_all_but_poi(&mut h, &mut held);
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    assert!(held.iter().any(|(k, _)| *k == key(CHUNK)));
    deliver_poi(&mut h, held);
    assert_eq!(
        (
            h.chunks.poi.is_chunk_loaded(CHUNK),
            h.chunks.poi.get_type(PLACE)
        ),
        (false, None)
    );
}
