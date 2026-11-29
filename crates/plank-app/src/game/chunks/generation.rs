//! Generation off the tick thread (ADR 0004): chunks the generator says are slow
//! ([`ChunkGenerator::offload`], the noise generators) are made by one pool of worker threads
//! shared by every level, and each result comes back through the inbox as
//! [`IoCompletion::ChunkGenerated`], like a chunk load.
//!
//! Each level submits through its own [`GenerationQueue`], and every job carries the
//! generator of its level. Requests are numbered per level in the order the game thread
//! submits them. A worker first runs [`ChunkGenerator::prepare`] (the part that may run in
//! parallel), then waits until every earlier request of the same level has finished its
//! [`ChunkGenerator::generate`] and runs its own, so what generation shares between the
//! chunks of a level (decoration into shared proto chunks) is built in request order, exactly
//! as when the tick thread generated one chunk after another, whatever the number of workers
//! or their timing. Levels do not wait for each other. A holder that unloads before its
//! request runs cancels it ([`CancelFlag`]); a cancelled request still takes its turn but
//! makes nothing.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use plank_data::dimension::DimensionType;
use plank_ports::{ChunkGenerator, ChunkKey, IoCompletion, IoCompletionSink};
use tracing::error;

/// Set when the holder that asked for a generation is gone, so the worker skips the work.
#[derive(Debug, Clone, Default)]
pub(crate) struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    /// Cancels the request.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl PartialEq for CancelFlag {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Whose turn it is to run the ordered part of a level's generation.
#[derive(Debug, Default)]
struct Turn {
    current: Mutex<u64>,
    changed: Condvar,
}

impl Turn {
    fn wait_for(&self, ticket: u64) {
        let guard = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        drop(
            self.changed
                .wait_while(guard, |current| *current != ticket)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    fn finish(&self, ticket: u64) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        *current = ticket + 1;
        self.changed.notify_all();
    }
}

struct Job {
    key: ChunkKey,
    dimension: &'static DimensionType,
    /// The generator of the job's level.
    generator: Arc<dyn ChunkGenerator>,
    /// The turn order of the job's level.
    turn: Arc<Turn>,
    ticket: u64,
    cancel: CancelFlag,
}

/// The worker threads and their queue, shared by every level. Once the pool and every
/// [`GenerationQueue`] are dropped, the workers finish the request they are on and stop; the
/// queue's remaining requests are dropped with it.
pub(crate) struct GenerationPool {
    jobs: flume::Sender<Job>,
}

impl std::fmt::Debug for GenerationPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerationPool").finish_non_exhaustive()
    }
}

impl GenerationPool {
    /// Starts `threads` workers (at least one) that report to `sink`.
    pub fn new(sink: &Arc<dyn IoCompletionSink>, threads: usize) -> Self {
        let (jobs, queue) = flume::unbounded::<Job>();
        for index in 0..threads.max(1) {
            let queue = queue.clone();
            let sink = Arc::clone(sink);
            let spawned = std::thread::Builder::new()
                .name(format!("plank-generation-{index}"))
                .spawn(move || {
                    while let Ok(job) = queue.recv() {
                        run(&*sink, &job);
                    }
                });
            if let Err(cause) = spawned {
                error!("Could not start a chunk generation thread: {cause}");
            }
        }
        Self { jobs }
    }

    /// A queue for one level, whose chunks `generator` makes in submission order.
    pub fn queue(&self, generator: &Arc<dyn ChunkGenerator>) -> GenerationQueue {
        GenerationQueue {
            jobs: self.jobs.clone(),
            generator: Arc::clone(generator),
            turn: Arc::new(Turn::default()),
            next_ticket: 0,
        }
    }
}

/// One level's way into the shared [`GenerationPool`]: its generator and its turn order.
pub(crate) struct GenerationQueue {
    jobs: flume::Sender<Job>,
    generator: Arc<dyn ChunkGenerator>,
    turn: Arc<Turn>,
    next_ticket: u64,
}

impl std::fmt::Debug for GenerationQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerationQueue")
            .field("submitted", &self.next_ticket)
            .finish_non_exhaustive()
    }
}

impl GenerationQueue {
    /// Queues the generation of `key`; the result arrives as [`IoCompletion::ChunkGenerated`]
    /// unless the returned flag is cancelled first.
    pub fn submit(&mut self, key: ChunkKey, dimension: &'static DimensionType) -> CancelFlag {
        let cancel = CancelFlag::default();
        let job = Job {
            key,
            dimension,
            generator: Arc::clone(&self.generator),
            turn: Arc::clone(&self.turn),
            ticket: self.next_ticket,
            cancel: cancel.clone(),
        };
        self.next_ticket += 1;
        // Only fails when every worker is gone; the holder then waits for a chunk that never
        // comes, and the spawn failure was logged.
        let _ = self.jobs.send(job);
        cancel
    }
}

/// One request on a worker.
fn run(sink: &dyn IoCompletionSink, job: &Job) {
    let pos = job.key.pos;
    let generator = job.generator.as_ref();
    let prepared = job.cancel.is_cancelled()
        || catch_unwind(AssertUnwindSafe(|| generator.prepare(pos, job.dimension))).is_ok();
    job.turn.wait_for(job.ticket);
    let result: Option<Result<_, Box<dyn Any + Send>>> = if job.cancel.is_cancelled() {
        None
    } else if prepared {
        Some(catch_unwind(AssertUnwindSafe(|| {
            generator.generate(pos, job.dimension)
        })))
    } else {
        Some(Err(Box::new("the preparation failed")))
    };
    job.turn.finish(job.ticket);
    match result {
        None => {}
        Some(Ok(chunk)) => sink.complete(IoCompletion::ChunkGenerated {
            key: job.key,
            chunk: Some(Box::new(chunk)),
        }),
        Some(Err(_)) => {
            error!("Generating chunk [{}, {}] failed", pos.x, pos.z);
            sink.complete(IoCompletion::ChunkGenerated {
                key: job.key,
                chunk: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use plank_data::dimension::dimension_type;
    use plank_ports::testing::CollectingSink;
    use plank_types::ChunkPos;
    use plank_world::Chunk;

    use super::*;

    fn overworld() -> &'static DimensionType {
        dimension_type("minecraft:overworld").unwrap()
    }

    /// Records the order of the ordered part; earlier positions take longer to prepare, so
    /// parallel workers finish preparing out of order.
    struct Recording {
        prepared: AtomicUsize,
        order: Mutex<Vec<i32>>,
        fail_at: Option<i32>,
    }

    impl ChunkGenerator for Recording {
        fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
            assert_ne!(Some(pos.x), self.fail_at, "generator failure");
            self.order.lock().unwrap().push(pos.x);
            Chunk::empty(pos, dimension, 0)
        }

        fn offload(&self) -> bool {
            true
        }

        fn prepare(&self, pos: ChunkPos, _dimension: &'static DimensionType) {
            self.prepared.fetch_add(1, Ordering::SeqCst);
            let millis = u64::try_from(8 - pos.x).unwrap_or(0) * 5;
            std::thread::sleep(Duration::from_millis(millis));
        }

        fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
            0
        }
    }

    fn recording(fail_at: Option<i32>) -> Arc<Recording> {
        Arc::new(Recording {
            prepared: AtomicUsize::new(0),
            order: Mutex::new(Vec::new()),
            fail_at,
        })
    }

    fn as_dyn(generator: &Arc<Recording>) -> Arc<dyn ChunkGenerator> {
        generator.clone()
    }

    fn wait_for(sink: &CollectingSink, count: usize) -> Vec<IoCompletion> {
        let mut all = Vec::new();
        for _ in 0..2000 {
            all.extend(sink.drain());
            if all.len() >= count {
                return all;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("only {} of {count} completions arrived", all.len());
    }

    #[test]
    fn the_ordered_part_runs_in_request_order_whatever_the_workers() {
        let generator = recording(None);
        let sink = CollectingSink::new();
        let pool = GenerationPool::new(&(sink.clone() as Arc<dyn IoCompletionSink>), 4);
        let mut pool = pool.queue(&as_dyn(&generator));
        for x in 0..8 {
            pool.submit(ChunkKey::overworld(ChunkPos::new(x, 0)), overworld());
        }
        let done = wait_for(&sink, 8);
        assert_eq!(*generator.order.lock().unwrap(), (0..8).collect::<Vec<_>>());
        assert_eq!(generator.prepared.load(Ordering::SeqCst), 8);
        let mut keys: Vec<i32> = done
            .into_iter()
            .map(|completion| match completion {
                IoCompletion::ChunkGenerated {
                    key,
                    chunk: Some(chunk),
                } => {
                    assert_eq!(chunk.pos(), key.pos);
                    key.pos.x
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn a_cancelled_request_makes_nothing_and_does_not_block_the_others() {
        let generator = recording(None);
        let sink = CollectingSink::new();
        let pool = GenerationPool::new(&(sink.clone() as Arc<dyn IoCompletionSink>), 2);
        let mut pool = pool.queue(&as_dyn(&generator));
        let cancelled = pool.submit(ChunkKey::overworld(ChunkPos::new(0, 0)), overworld());
        cancelled.cancel();
        pool.submit(ChunkKey::overworld(ChunkPos::new(1, 0)), overworld());
        let done = wait_for(&sink, 1);
        assert_eq!(done.len(), 1);
        assert!(matches!(
            &done[0],
            IoCompletion::ChunkGenerated { key, chunk: Some(_) } if key.pos.x == 1
        ));
        assert_eq!(*generator.order.lock().unwrap(), [1]);
        std::thread::sleep(Duration::from_millis(50));
        assert!(sink.drain().is_empty());
    }

    #[test]
    fn a_failing_generation_reports_none_and_the_next_still_runs() {
        let generator = recording(Some(1));
        let sink = CollectingSink::new();
        let pool = GenerationPool::new(&(sink.clone() as Arc<dyn IoCompletionSink>), 3);
        let mut pool = pool.queue(&as_dyn(&generator));
        for x in 0..3 {
            pool.submit(ChunkKey::overworld(ChunkPos::new(x, 0)), overworld());
        }
        let done = wait_for(&sink, 3);
        let failed: Vec<i32> = done
            .iter()
            .filter_map(|completion| match completion {
                IoCompletion::ChunkGenerated { key, chunk: None } => Some(key.pos.x),
                _ => None,
            })
            .collect();
        assert_eq!(failed, [1]);
        assert_eq!(*generator.order.lock().unwrap(), [0, 2]);
    }

    /// Two levels share the workers: each level's ordered part runs in its own request order,
    /// every job uses its own level's generator, and the results carry their level.
    #[test]
    fn levels_share_the_workers_and_keep_their_own_order() {
        let overworld_generator = recording(None);
        let nether_generator = recording(None);
        let sink = CollectingSink::new();
        let pool = GenerationPool::new(&(sink.clone() as Arc<dyn IoCompletionSink>), 3);
        let mut overworld_queue = pool.queue(&as_dyn(&overworld_generator));
        let mut nether_queue = pool.queue(&as_dyn(&nether_generator));
        for x in 0..6 {
            overworld_queue.submit(ChunkKey::overworld(ChunkPos::new(x, 0)), overworld());
            nether_queue.submit(
                ChunkKey::new(plank_ports::LevelId::NETHER, ChunkPos::new(x, 1)),
                overworld(),
            );
        }
        let done = wait_for(&sink, 12);
        assert_eq!(
            *overworld_generator.order.lock().unwrap(),
            (0..6).collect::<Vec<_>>()
        );
        assert_eq!(
            *nether_generator.order.lock().unwrap(),
            (0..6).collect::<Vec<_>>()
        );
        for completion in done {
            let IoCompletion::ChunkGenerated {
                key,
                chunk: Some(chunk),
            } = completion
            else {
                panic!("unexpected {completion:?}");
            };
            assert_eq!(chunk.pos(), key.pos);
            let expected = if key.pos.z == 1 {
                plank_ports::LevelId::NETHER
            } else {
                plank_ports::LevelId::OVERWORLD
            };
            assert_eq!(key.level, expected);
        }
    }
}
