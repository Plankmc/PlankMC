//! Generation off the tick thread (ADR 0004): chunks the generator says are slow
//! ([`ChunkGenerator::offload`], the noise generators) are made by one pool of worker threads
//! shared by every level, and each result comes back through the inbox as
//! [`IoCompletion::ChunkGenerated`], like a chunk load.
//!
//! Each level submits through its own [`GenerationQueue`], and every job carries the
//! generator of its level. Requests are numbered per level in the order the game thread
//! submits them. A worker first runs [`ChunkGenerator::prepare`] (the part that may run in
//! parallel), then hands the request over to its level's turn order and takes the next
//! request. [`ChunkGenerator::generate`] runs for one request after another in request order:
//! whichever worker hands over the request whose turn it is runs it, and every later request
//! already handed over, until it reaches one still being prepared. So what generation shares
//! between the chunks of a level (decoration into shared proto chunks) is built in request
//! order, exactly as when the tick thread generated one chunk after another, whatever the
//! number of workers or their timing, and no worker sits idle while an earlier request is
//! still being prepared. Levels do not wait for each other. A holder that unloads before its
//! request runs cancels it ([`CancelFlag`]); a cancelled request still takes its turn but
//! makes nothing.

use std::any::Any;
use std::collections::BTreeMap;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use plank_data::dimension::DimensionType;
use plank_ports::{ChunkGenerator, ChunkKey, IoCompletion, IoCompletionSink};
use plank_types::ChunkPos;
use plank_world::{Chunk, ContainerKind};
use rustc_hash::FxHashMap;
use tracing::error;

/// Set when the holder that asked for a generation is gone, so the worker skips the work.
/// Carries the request's number so a completion can be matched to the holder waiting for it.
#[derive(Debug, Clone)]
pub(crate) struct CancelFlag {
    cancelled: Arc<AtomicBool>,
    request: u64,
}

impl CancelFlag {
    fn new(request: u64) -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            request,
        }
    }

    /// Cancels the request.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// The number this request was given when it was queued.
    pub fn request(&self) -> u64 {
        self.request
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl PartialEq for CancelFlag {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cancelled, &other.cancelled) && self.request == other.request
    }
}

/// The turn order of a level's ordered part: the requests prepared and handed over, waiting
/// for their turn, and whose turn it is.
#[derive(Default)]
struct Turn {
    state: Mutex<TurnState>,
}

#[derive(Default)]
struct TurnState {
    /// The ticket whose ordered part runs next.
    next: u64,
    /// Prepared requests waiting for their turn, by ticket, with whether the preparation
    /// succeeded.
    ready: BTreeMap<u64, (Job, bool)>,
    /// A worker is running the ordered parts of this level now.
    running: bool,
}

impl Turn {
    /// Hands over a prepared request. Unless another worker is running this level's ordered
    /// parts, runs every handed-over request whose turn it is, in ticket order, reporting each
    /// to `sink`; that worker picks up requests handed over meanwhile, so none waits for a
    /// worker.
    fn hand_over(&self, sink: &dyn IoCompletionSink, job: Job, prepared: bool) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.ready.insert(job.ticket, (job, prepared));
        if state.running {
            return;
        }
        state.running = true;
        loop {
            let ticket = state.next;
            let Some((job, prepared)) = state.ready.remove(&ticket) else {
                state.running = false;
                return;
            };
            drop(state);
            run_ordered(sink, &job, prepared);
            state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.next = ticket + 1;
        }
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
    work: Work,
    /// A blocking submitter waiting here instead of the sink (`None` for a
    /// normal submit): the ordered part answers on this channel.
    reply: Option<Reply>,
}

/// The answer of a blocking submit.
enum Reply {
    /// A generated chunk (`None` when the generation failed or was cancelled).
    Chunk(std::sync::mpsc::Sender<Option<Box<Chunk>>>),
    /// The values of a 26.4 biomes step (`None` when the generator has no step).
    Retrogen(std::sync::mpsc::Sender<Option<Vec<Vec<u32>>>>),
}

/// What a job makes: a new chunk, or the 26.4 biomes step of a stored one.
enum Work {
    Generate,
    /// The step of a stored chunk that owes it: it reads the stored noise of its neighbours.
    Retrogen(RetrogenWork),
}

/// The neighbours of one retrogen step, as the tick thread classified them.
pub(crate) struct RetrogenWork {
    /// The chunk's whole section range.
    pub sections: Range<i32>,
    /// Per neighbour position, its stored noise biomes; `None` answers the generator's
    /// source (a finished or generated neighbour).
    pub answers: FxHashMap<ChunkPos, Option<Arc<Vec<Vec<u32>>>>>,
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
            // The worker keeps the version of the server that started the pool: several
            // in-process servers of different versions may share this process (tests).
            let version = plank_data::game_data::current();
            let spawned = std::thread::Builder::new()
                .name(format!("plank-generation-{index}"))
                .spawn(move || {
                    plank_data::game_data::with_version(version, || {
                        while let Ok(job) = queue.recv() {
                            run(&*sink, job);
                        }
                    });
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
        self.enqueue(key, dimension, Work::Generate)
    }

    /// Generates `key` through the same turn order and blocks the caller until
    /// the chunk is made (vanilla's blocking `getChunk`): the synchronous read a
    /// command needs. `None` when the pool is gone or the generation failed.
    pub fn submit_blocking(
        &mut self,
        key: ChunkKey,
        dimension: &'static DimensionType,
    ) -> Option<Box<Chunk>> {
        let (reply, answer) = std::sync::mpsc::channel();
        self.enqueue_reply(key, dimension, Work::Generate, Some(Reply::Chunk(reply)));
        answer.recv().ok().flatten()
    }

    /// Queues the 26.4 biomes step of the stored chunk at `key`; the result arrives as
    /// [`IoCompletion::RetrogenUpscaled`] unless the returned flag is cancelled first.
    pub fn submit_retrogen(
        &mut self,
        key: ChunkKey,
        dimension: &'static DimensionType,
        sections: Range<i32>,
        answers: FxHashMap<ChunkPos, Option<Arc<Vec<Vec<u32>>>>>,
    ) -> CancelFlag {
        self.enqueue(
            key,
            dimension,
            Work::Retrogen(RetrogenWork { sections, answers }),
        )
    }

    /// Runs the 26.4 biomes step of the stored chunk at `key` through the same turn order,
    /// blocking the caller until it is done (vanilla's blocking `getChunk`): the
    /// synchronous read a command needs. `None` when the generator has no step.
    pub fn submit_retrogen_blocking(
        &mut self,
        key: ChunkKey,
        dimension: &'static DimensionType,
        sections: Range<i32>,
        answers: FxHashMap<ChunkPos, Option<Arc<Vec<Vec<u32>>>>>,
    ) -> Option<Vec<Vec<u32>>> {
        let (reply, answer) = std::sync::mpsc::channel();
        self.enqueue_reply(
            key,
            dimension,
            Work::Retrogen(RetrogenWork { sections, answers }),
            Some(Reply::Retrogen(reply)),
        );
        answer.recv().ok().flatten()
    }

    fn enqueue(
        &mut self,
        key: ChunkKey,
        dimension: &'static DimensionType,
        work: Work,
    ) -> CancelFlag {
        self.enqueue_reply(key, dimension, work, None)
    }

    fn enqueue_reply(
        &mut self,
        key: ChunkKey,
        dimension: &'static DimensionType,
        work: Work,
        reply: Option<Reply>,
    ) -> CancelFlag {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        let cancel = CancelFlag::new(ticket);
        let job = Job {
            key,
            dimension,
            generator: Arc::clone(&self.generator),
            turn: Arc::clone(&self.turn),
            ticket,
            cancel: cancel.clone(),
            work,
            reply,
        };
        // Only fails when every worker is gone; the holder then waits for a chunk that never
        // comes, and the spawn failure was logged.
        let _ = self.jobs.send(job);
        cancel
    }
}

/// One request on a worker: its preparation, then its hand-over to the level's turn order.
fn run(sink: &dyn IoCompletionSink, job: Job) {
    let generator = job.generator.as_ref();
    let prepared = match &job.work {
        // The biomes step reads only the stored answers; nothing is prepared in parallel.
        Work::Retrogen(_) => true,
        Work::Generate => {
            job.cancel.is_cancelled()
                || catch_unwind(AssertUnwindSafe(|| {
                    generator.prepare(job.key.pos, job.dimension);
                }))
                .is_ok()
        }
    };
    let turn = Arc::clone(&job.turn);
    turn.hand_over(sink, job, prepared);
}

/// The ordered part of one request, on its turn: its generation or its biomes step,
/// reported to `sink` or to the blocking submitter.
#[allow(
    clippy::too_many_lines,
    reason = "one match over the work kinds, each arm with its sink and reply forms"
)]
fn run_ordered(sink: &dyn IoCompletionSink, job: &Job, prepared: bool) {
    let pos = job.key.pos;
    let generator = job.generator.as_ref();
    if job.cancel.is_cancelled() {
        match &job.reply {
            Some(Reply::Chunk(reply)) => {
                let _ = reply.send(None);
            }
            Some(Reply::Retrogen(reply)) => {
                let _ = reply.send(None);
            }
            None => {}
        }
        return;
    }
    match &job.work {
        Work::Generate => {
            let result: Option<Result<_, Box<dyn Any + Send>>> = if prepared {
                Some(catch_unwind(AssertUnwindSafe(|| {
                    generator.generate(pos, job.dimension)
                })))
            } else {
                Some(Err(Box::new("the preparation failed")))
            };
            match result {
                None => {}
                Some(Ok(chunk)) => match &job.reply {
                    Some(Reply::Chunk(reply)) => {
                        let _ = reply.send(Some(Box::new(chunk)));
                    }
                    Some(Reply::Retrogen(_)) => {
                        unreachable!("a generation job answers with a chunk")
                    }
                    None => {
                        sink.complete(IoCompletion::ChunkGenerated {
                            key: job.key,
                            request: job.ticket,
                            chunk: Some(Box::new(chunk)),
                        });
                    }
                },
                Some(Err(_)) => {
                    error!("Generating chunk [{}, {}] failed", pos.x, pos.z);
                    match &job.reply {
                        Some(Reply::Chunk(reply)) => {
                            let _ = reply.send(None);
                        }
                        Some(Reply::Retrogen(_)) => {
                            unreachable!("a generation job answers with a chunk")
                        }
                        None => {
                            sink.complete(IoCompletion::ChunkGenerated {
                                key: job.key,
                                request: job.ticket,
                                chunk: None,
                            });
                        }
                    }
                }
            }
        }
        Work::Retrogen(work) => {
            let low = work.sections.start;
            let stored_noise = |x: i32, y: i32, z: i32| {
                let at = ChunkPos::new(x >> 2, z >> 2);
                let cells = work.answers.get(&at)?.as_ref()?;
                let index = usize::try_from(y - low * 4).ok()?;
                let section = cells.get(index >> 2)?;
                let cell = ContainerKind::Biomes.index(
                    usize::try_from(x & 3).ok()?,
                    usize::try_from(y & 3).ok()?,
                    usize::try_from(z & 3).ok()?,
                );
                section.get(cell).copied()
            };
            // A neighbour without stored noise answers from the generator's source.
            let finished = |_: i32, _: i32| None;
            let values = catch_unwind(AssertUnwindSafe(|| {
                generator.upscale_retrogen_biomes(
                    pos,
                    job.dimension,
                    work.sections.clone(),
                    &stored_noise,
                    &finished,
                )
            }));
            let values = if let Ok(values) = values {
                values
            } else {
                error!(
                    "The 26.4 biomes step of chunk [{}, {}] failed",
                    pos.x, pos.z
                );
                None
            };
            match &job.reply {
                Some(Reply::Retrogen(reply)) => {
                    let _ = reply.send(values);
                }
                Some(Reply::Chunk(_)) => {
                    unreachable!("a biomes step answers with its values")
                }
                None => {
                    sink.complete(IoCompletion::RetrogenUpscaled {
                        key: job.key,
                        request: job.ticket,
                        values,
                    });
                }
            }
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
        plank_mojang::testing::install_registries().expect("official server jar");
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
                    ..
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

    /// The first request prepares slowly; the others prepare at once and record how many
    /// preparations had finished when the first ordered part ran.
    struct SlowFirst {
        prepared: AtomicUsize,
        prepared_at_first_generate: Mutex<Option<usize>>,
        order: Mutex<Vec<i32>>,
    }

    impl ChunkGenerator for SlowFirst {
        fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
            self.prepared_at_first_generate
                .lock()
                .unwrap()
                .get_or_insert(self.prepared.load(Ordering::SeqCst));
            self.order.lock().unwrap().push(pos.x);
            Chunk::empty(pos, dimension, 0)
        }

        fn offload(&self) -> bool {
            true
        }

        fn prepare(&self, pos: ChunkPos, _dimension: &'static DimensionType) {
            if pos.x == 0 {
                std::thread::sleep(Duration::from_millis(300));
            }
            self.prepared.fetch_add(1, Ordering::SeqCst);
        }

        fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
            0
        }
    }

    /// A worker that finished preparing does not wait for an earlier request still being
    /// prepared: it goes on with the next requests, and the ordered parts still run in request
    /// order once the first is prepared.
    #[test]
    fn workers_prepare_ahead_while_an_earlier_request_is_prepared() {
        let generator = Arc::new(SlowFirst {
            prepared: AtomicUsize::new(0),
            prepared_at_first_generate: Mutex::new(None),
            order: Mutex::new(Vec::new()),
        });
        let sink = CollectingSink::new();
        let pool = GenerationPool::new(&(sink.clone() as Arc<dyn IoCompletionSink>), 2);
        let mut queue = pool.queue(&(generator.clone() as Arc<dyn ChunkGenerator>));
        for x in 0..10 {
            queue.submit(ChunkKey::overworld(ChunkPos::new(x, 0)), overworld());
        }
        wait_for(&sink, 10);
        assert_eq!(
            *generator.order.lock().unwrap(),
            (0..10).collect::<Vec<_>>()
        );
        assert_eq!(
            *generator.prepared_at_first_generate.lock().unwrap(),
            Some(10)
        );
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
            IoCompletion::ChunkGenerated {
                key,
                chunk: Some(_),
                ..
            } if key.pos.x == 1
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
                IoCompletion::ChunkGenerated {
                    key, chunk: None, ..
                } => Some(key.pos.x),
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
                ..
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
