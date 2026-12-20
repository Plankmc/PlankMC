//! Paper's world configuration that M11c1 reads (decision L11): named constants at Paper's
//! defaults, until a configuration surface exposes them.

/// Paper's thunder chance: a thundering level strikes a spawning chunk when the
/// level random's `nextInt(chance)` is 0 (vanilla's 100000).
pub const THUNDER_CHANCE: i32 = 100_000;

/// `entities.spawning.skeleton-horse-thunder-spawn-chance`: the chance that a strike makes a
/// skeleton horse trap (vanilla's local difficulty × 0.01).
pub const SKELETON_HORSE_THUNDER_SPAWN_CHANCE: f64 = 0.01;

/// `entities.behavior.pillager-patrols.spawn-chance`: the chance a due patrol attempt spawns.
pub const PATROL_SPAWN_CHANCE: f64 = 0.2;

/// `entities.behavior.pillager-patrols.spawn-delay.ticks`: the fixed part of the delay between
/// patrol attempts.
pub const PATROL_SPAWN_DELAY_TICKS: i32 = 12_000;

/// The random part of the delay between patrol attempts: `nextInt(1200)`, 0 to 1199 ticks.
pub const PATROL_SPAWN_DELAY_RANDOM: i32 = 1_200;

/// `entities.behavior.pillager-patrols.start.day`: patrols spawn from this day on.
pub const PATROL_START_DAY: i64 = 5;

/// `entities.behavior.pillager-patrols.start.per-player`: false, the level's day counts.
pub const PATROL_START_PER_PLAYER: bool = false;

/// `entities.behavior.pillager-patrols.spawn-delay.per-player`: false, one delay per level.
pub const PATROL_DELAY_PER_PLAYER: bool = false;

/// `entities.behavior.phantoms-spawn-attempt-min-seconds`: the shortest delay between phantom
/// attempts.
pub const PHANTOM_SPAWN_ATTEMPT_MIN_SECONDS: i32 = 60;

/// `entities.behavior.phantoms-spawn-attempt-max-seconds`: the longest delay between phantom
/// attempts (the delay is the minimum plus `nextInt(max - min + 1)` seconds).
pub const PHANTOM_SPAWN_ATTEMPT_MAX_SECONDS: i32 = 119;

/// `entities.behavior.player-insomnia-start-ticks`: the ticks since rest before phantoms may
/// come (vanilla's three days).
pub const PHANTOM_INSOMNIA_START_TICKS: i32 = 72_000;

/// `entities.behavior.phantoms-do-not-spawn-on-creative-players`: creative players are skipped,
/// as spectators are.
pub const PHANTOM_EXCLUDE_CREATIVE: bool = true;

/// `unsupported-settings.fix-invulnerable-end-crystal-exploit`: a crystal the dragon fight
/// generated that is still invulnerable outside an active respawn ritual (or in another
/// world) becomes vulnerable again and loses its beam.
pub const FIX_INVULNERABLE_END_CRYSTAL_EXPLOIT: bool = true;

/// `fishing-time-range.minimum`: the shortest wait before a fish starts to come, in ticks.
pub const FISHING_MIN_WAIT_TIME: i32 = 100;

/// `fishing-time-range.maximum`: the longest wait before a fish starts to come, in ticks.
pub const FISHING_MAX_WAIT_TIME: i32 = 600;
