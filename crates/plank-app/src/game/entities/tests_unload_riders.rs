//! A vehicle and its riders that stand on both sides of a chunk border, when only one of the
//! two chunks leaves: every one of them is on disk exactly once, and comes back once.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use plank_nbt::Compound;
use plank_ports::testing::MemoryStorage;
use plank_types::ChunkPos;

use super::super::tests::{Channel, pump, state_full, test_ports};
use super::super::{Inbound, ServerState};
use super::tests::{info, key};

/// The chunks on both sides of the border at x 160.
const WEST: ChunkPos = ChunkPos::new(9, 0);
const EAST: ChunkPos = ChunkPos::new(10, 0);

struct Server {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
}

impl Server {
    fn new() -> Self {
        let (state, storage, channel) = state_full(
            2,
            |tuning| tuning.chunk_unload_delay_ticks = 2,
            info(),
            |settings| settings.pause_when_empty_seconds = 0,
            test_ports(),
        );
        let mut server = Self {
            state,
            storage,
            channel,
        };
        server.run("gamerule spawn_mobs false");
        server
    }

    fn run(&mut self, line: &str) {
        self.state.handle(
            Inbound::Console {
                line: line.to_owned(),
            },
            Instant::now(),
        );
    }

    fn ticks(&mut self, count: usize) {
        for _ in 0..count {
            self.state.tick(Instant::now());
            pump(&mut self.state, &self.storage, &self.channel);
        }
    }

    fn force(&mut self, action: &str, chunk: i32) {
        self.run(&format!("forceload {action} {} 0", chunk * 16));
    }

    fn ready(&self, chunk: ChunkPos) -> bool {
        self.state.world.chunks.is_ready(chunk)
    }

    /// How far around a forced chunk the chunks are loaded.
    fn reach(&mut self) -> i32 {
        self.force("add", 40);
        self.ticks(40);
        let reach = (0..20)
            .take_while(|offset| self.ready(ChunkPos::new(40 + offset, 0)))
            .count();
        self.force("remove", 40);
        self.ticks(40);
        i32::try_from(reach).unwrap() - 1
    }

    /// The chunk of each live record of the boat, by custom name.
    fn live(&self) -> BTreeMap<String, Vec<ChunkPos>> {
        let mut found: BTreeMap<String, Vec<ChunkPos>> = BTreeMap::new();
        for entity in self.state.block_changes.context.entities.iter() {
            if let Some(tag) = entity.base.tags.first() {
                found
                    .entry(tag.clone())
                    .or_default()
                    .push(super::chunk_of(entity));
            }
        }
        found
    }

    /// How often each of them is on disk, inside a vehicle or on its own.
    fn stored(&self) -> BTreeMap<String, usize> {
        fn count(record: &Compound, found: &mut BTreeMap<String, usize>) {
            if let Some(tag) = record.list("Tags").and_then(|tags| tags.first()?.as_str()) {
                *found.entry(tag.to_owned()).or_default() += 1;
            }
            for rider in record.list("Passengers").into_iter().flatten() {
                if let Some(rider) = rider.as_compound() {
                    count(rider, found);
                }
            }
        }
        let mut found = BTreeMap::new();
        for chunk in [WEST, EAST] {
            if let Some(save) = self.storage.entities(key(chunk)) {
                for record in &save.entities {
                    count(record, &mut found);
                }
            }
        }
        found
    }
}

fn once_each() -> BTreeMap<String, usize> {
    ["back", "boat", "front"]
        .map(|name| (name.to_owned(), 1))
        .into()
}

/// A boat across the border with a pig on each side, once with the boat's chunk leaving first
/// and once with the other: after a save, a stop and in the end the reload, all three are
/// there once.
#[test]
fn riders_across_a_border_are_saved_once_whichever_chunk_leaves_first() {
    let mut wrong = Vec::new();
    for stays in [WEST, EAST] {
        for stop in [false, true] {
            let mut server = Server::new();
            let reach = server.reach();
            for chunk in [WEST, EAST] {
                server.force("add", chunk.x);
            }
            server.ticks(40);
            // Facing west: the front seat is on the smaller x.
            server.run(
                "summon minecraft:oak_boat 160.2 -60 8.5 {Tags:[\"boat\"],Rotation:[90f,0f],\
                 NoGravity:1b,Passengers:[\
                 {id:\"minecraft:pig\",Tags:[\"front\"],NoAI:1b,PersistenceRequired:1b},\
                 {id:\"minecraft:pig\",Tags:[\"back\"],NoAI:1b,PersistenceRequired:1b}]}",
            );
            server.ticks(3);
            let live = server.live();
            assert_eq!(live["boat"], [EAST], "the setup");
            assert_eq!(live["front"], [WEST], "the setup");

            // Only the outermost chunk around the new forced one still loads of the two.
            let keeper = if stays == WEST {
                WEST.x - reach
            } else {
                EAST.x + reach
            };
            server.force("add", keeper);
            server.ticks(40);
            for chunk in [WEST, EAST] {
                server.force("remove", chunk.x);
            }
            server.ticks(60);
            assert_eq!(
                (server.ready(WEST), server.ready(EAST)),
                (stays == WEST, stays == EAST),
                "one of the two left"
            );

            if stop {
                server.state.shutdown();
                pump(&mut server.state, &server.storage, &server.channel);
                if server.stored() != once_each() {
                    wrong.push(format!("{stays:?} stays, stop: {:?}", server.stored()));
                }
                continue;
            }
            server.run("save-all flush");
            server.ticks(2);
            if server.stored() != once_each() {
                wrong.push(format!("{stays:?} stays, save-all: {:?}", server.stored()));
            }
            for chunk in [WEST, EAST] {
                server.force("add", chunk.x);
            }
            server.ticks(40);
            let live = server.live();
            let there: BTreeMap<String, usize> = live
                .iter()
                .map(|(name, chunks)| (name.clone(), chunks.len()))
                .collect();
            if there != once_each() {
                wrong.push(format!("{stays:?} stays, loaded again: {live:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
