//! The tick rate manager behind `/tick` (M6 D16; vanilla `TickRateManager` and
//! `ServerTickRateManager`).
//!
//! It owns the tick rate (and so the loop period), freezing, stepping a frozen game and
//! sprinting. [`GameLoop::run`](super::GameLoop::run) asks it for the period and whether a
//! tick sprints (no wait); [`ServerState::tick`](super::ServerState) calls
//! [`TickRateManager::tick`] first and gates game time, clocks and weather on
//! [`TickRateManager::runs_normally`]. The state is server-global, as in vanilla: a regionised
//! driver keeps it in the driver, not in a world.
//!
//! Changes clients must see (`ticking_state`, `ticking_step`) and finished sprints are queued
//! here and broadcast by the server state after each change ([`ServerState::flush_tick_rate`]).

use std::time::{Duration, Instant};

use plank_protocol::packets::play::{TickingState, TickingStep};
use plank_protocol::types::VarInt;

use super::ServerState;

/// `TickRateManager.MIN_TICKRATE`.
pub(crate) const MIN_TICK_RATE: f32 = 1.0;

const NANOS_PER_SECOND: f64 = 1_000_000_000.0;
const NANOS_PER_MILLI: f64 = 1_000_000.0;

/// A change clients must be told about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TickUpdate {
    /// `ticking_state`: the rate and whether the game is frozen.
    State {
        /// Ticks per second.
        tick_rate: f32,
        /// Whether the game is frozen.
        frozen: bool,
    },
    /// `ticking_step`: the frozen ticks still to run.
    Step {
        /// `frozenTicksToRun`.
        steps: i32,
    },
}

/// A finished sprint: vanilla sends `commands.tick.sprint.report` (`%s` ticks per second as an
/// int, `%s` ms per tick with two decimals) from the server source, broadcast to admins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SprintReport {
    /// Achieved ticks per second (Java `(int)` of the double).
    pub ticks_per_second: i32,
    /// Milliseconds per tick, formatted `%.2f`.
    pub ms_per_tick: String,
}

impl SprintReport {
    /// The translation key.
    pub const KEY: &'static str = "commands.tick.sprint.report";

    /// The translation arguments, in order: the ticks per second as an int (vanilla passes
    /// the Java `int`), the milliseconds per tick as text.
    pub fn args(&self) -> Vec<plank_types::text::TranslationArg> {
        vec![
            self.ticks_per_second.into(),
            self.ms_per_tick.clone().into(),
        ]
    }
}

/// What a client-visible snapshot of the manager says; the world keeps a copy for the join
/// sequence and movement validation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TickingView {
    /// Ticks per second.
    pub tick_rate: f32,
    /// Whether the game is frozen.
    pub frozen: bool,
    /// `frozenTicksToRun`.
    pub frozen_ticks_to_run: i32,
    /// Whether game elements ran this tick ([`TickRateManager::runs_normally`]).
    pub runs_normally: bool,
}

impl Default for TickingView {
    fn default() -> Self {
        TickRateManager::default().view()
    }
}

impl TickingView {
    /// `ClientboundTickingStatePacket.from(manager)`.
    pub fn state_packet(&self) -> TickingState {
        TickingState {
            tick_rate: self.tick_rate,
            frozen: self.frozen,
        }
    }

    /// `ClientboundTickingStepPacket.from(manager)`.
    pub fn step_packet(&self) -> TickingStep {
        TickingStep {
            steps: VarInt(self.frozen_ticks_to_run),
        }
    }
}

/// The tick rate, freeze, step and sprint state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TickRateManager {
    tick_rate: f32,
    nanos_per_tick: u64,
    frozen_ticks_to_run: i32,
    run_game_elements: bool,
    frozen: bool,
    remaining_sprint_ticks: i64,
    sprint_tick_start: Option<Instant>,
    sprint_time_spend: u64,
    scheduled_current_sprint_ticks: i64,
    previous_is_frozen: bool,
    updates: Vec<TickUpdate>,
    reports: Vec<SprintReport>,
}

impl Default for TickRateManager {
    fn default() -> Self {
        Self {
            tick_rate: 20.0,
            nanos_per_tick: 50_000_000,
            frozen_ticks_to_run: 0,
            run_game_elements: true,
            frozen: false,
            remaining_sprint_ticks: 0,
            sprint_tick_start: None,
            sprint_time_spend: 0,
            scheduled_current_sprint_ticks: 0,
            previous_is_frozen: false,
            updates: Vec::new(),
            reports: Vec::new(),
        }
    }
}

impl TickRateManager {
    // --- queries -----------------------------------------------------------------------------

    /// Ticks per second.
    pub fn tick_rate(&self) -> f32 {
        self.tick_rate
    }

    /// The tick period in nanoseconds (`(long) (1e9 / rate)`).
    pub fn nanos_per_tick(&self) -> u64 {
        self.nanos_per_tick
    }

    /// The tick period.
    pub fn period(&self) -> Duration {
        Duration::from_nanos(self.nanos_per_tick)
    }

    /// `millisecondsPerTick`: the period in milliseconds, in float.
    #[allow(clippy::cast_precision_loss, reason = "Java's (float) long")]
    pub fn millis_per_tick(&self) -> f32 {
        self.nanos_per_tick as f32 / 1_000_000.0
    }

    /// Whether game elements (game time, clocks, weather, later block ticks and entities) run
    /// this tick: not frozen, or stepping.
    pub fn runs_normally(&self) -> bool {
        self.run_game_elements
    }

    /// Whether the game is frozen.
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Whether a frozen game is stepping forward.
    pub fn is_stepping_forward(&self) -> bool {
        self.frozen_ticks_to_run > 0
    }

    /// The frozen ticks still to run.
    pub fn frozen_ticks_to_run(&self) -> i32 {
        self.frozen_ticks_to_run
    }

    /// Whether a sprint is scheduled.
    pub fn is_sprinting(&self) -> bool {
        self.scheduled_current_sprint_ticks > 0
    }

    /// The snapshot the world keeps.
    pub fn view(&self) -> TickingView {
        TickingView {
            tick_rate: self.tick_rate,
            frozen: self.frozen,
            frozen_ticks_to_run: self.frozen_ticks_to_run,
            runs_normally: self.run_game_elements,
        }
    }

    // --- changes -----------------------------------------------------------------------------

    /// `setTickRate`: at least [`MIN_TICK_RATE`]; clients get `ticking_state`.
    pub fn set_tick_rate(&mut self, rate: f32) {
        self.tick_rate = rate.max(MIN_TICK_RATE);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "Java's (long) of a positive double"
        )]
        {
            self.nanos_per_tick = (NANOS_PER_SECOND / f64::from(self.tick_rate)) as u64;
        }
        self.push_state();
    }

    /// `setFrozen`: clients get `ticking_state` (also when unchanged).
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
        self.push_state();
    }

    /// `stepGameIfPaused`: only while frozen; runs `ticks` game ticks. Clients get
    /// `ticking_step`.
    pub fn step_game_if_paused(&mut self, ticks: i32) -> bool {
        if !self.frozen {
            return false;
        }
        self.frozen_ticks_to_run = ticks;
        self.push_step();
        true
    }

    /// `stopStepping`: whether a step was running.
    pub fn stop_stepping(&mut self) -> bool {
        if self.frozen_ticks_to_run > 0 {
            self.frozen_ticks_to_run = 0;
            self.push_step();
            true
        } else {
            false
        }
    }

    /// `stopSprinting`: finishes a running sprint (its report is queued).
    pub fn stop_sprinting(&mut self) -> bool {
        if self.remaining_sprint_ticks > 0 {
            self.finish_sprint();
            true
        } else {
            false
        }
    }

    /// `requestGameToSprint`: sprints `ticks` ticks, unfrozen, then returns to the current
    /// frozen state. Returns whether a running sprint was interrupted (its report is not
    /// sent, as in vanilla).
    pub fn request_game_to_sprint(&mut self, ticks: i32) -> bool {
        let interrupted = self.remaining_sprint_ticks > 0;
        self.sprint_time_spend = 0;
        self.scheduled_current_sprint_ticks = i64::from(ticks);
        self.remaining_sprint_ticks = i64::from(ticks);
        self.previous_is_frozen = self.frozen;
        self.set_frozen(false);
        interrupted
    }

    /// `/tick freeze` and `/tick unfreeze` (`TickCommand.setFreeze`): freezing first stops a
    /// sprint and a step.
    pub fn freeze_command(&mut self, freeze: bool) {
        if freeze {
            if self.is_sprinting() {
                self.stop_sprinting();
            }
            if self.is_stepping_forward() {
                self.stop_stepping();
            }
        }
        self.set_frozen(freeze);
    }

    // --- the loop ----------------------------------------------------------------------------

    /// `TickRateManager.tick`, at the start of every server tick.
    pub fn tick(&mut self) {
        self.run_game_elements = !self.frozen || self.frozen_ticks_to_run > 0;
        if self.frozen_ticks_to_run > 0 {
            self.frozen_ticks_to_run -= 1;
        }
    }

    /// `checkShouldSprintThisTick`, before a tick while [`is_sprinting`](Self::is_sprinting):
    /// whether this tick sprints (takes no time budget). When the sprint is over it finishes
    /// (report queued) and the tick is a normal one.
    pub fn check_should_sprint_this_tick(&mut self, now: Instant) -> bool {
        if !self.run_game_elements {
            return false;
        }
        if self.remaining_sprint_ticks > 0 {
            self.sprint_tick_start = Some(now);
            self.remaining_sprint_ticks -= 1;
            true
        } else {
            self.finish_sprint();
            false
        }
    }

    /// `endTickWork`: adds a sprint tick's work time (tick plus message handling).
    pub fn end_tick_work(&mut self, now: Instant) {
        if let Some(start) = self.sprint_tick_start.take() {
            let spent = u64::try_from(now.duration_since(start).as_nanos()).unwrap_or(u64::MAX);
            self.sprint_time_spend = self.sprint_time_spend.saturating_add(spent);
        }
    }

    /// The queued client updates, oldest first.
    pub fn take_updates(&mut self) -> Vec<TickUpdate> {
        std::mem::take(&mut self.updates)
    }

    /// The queued sprint reports, oldest first.
    pub fn take_reports(&mut self) -> Vec<SprintReport> {
        std::mem::take(&mut self.reports)
    }

    /// `finishTickSprint`.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "Java's long/double conversions"
    )]
    fn finish_sprint(&mut self) {
        let completed = self.scheduled_current_sprint_ticks - self.remaining_sprint_ticks;
        let millis = (self.sprint_time_spend as f64).max(1.0) / NANOS_PER_MILLI;
        // Java: `(int) (1000L * completedTicks / millisecondsToComplete)`, saturating.
        let ticks_per_second = (1000.0 * completed as f64 / millis) as i32;
        let ms_per_tick = if completed == 0 {
            java_fixed(f64::from(self.millis_per_tick()), 2)
        } else {
            java_fixed(millis / completed as f64, 2)
        };
        self.scheduled_current_sprint_ticks = 0;
        self.sprint_time_spend = 0;
        self.reports.push(SprintReport {
            ticks_per_second,
            ms_per_tick,
        });
        self.remaining_sprint_ticks = 0;
        self.set_frozen(self.previous_is_frozen);
    }

    fn push_state(&mut self) {
        self.updates.push(TickUpdate::State {
            tick_rate: self.tick_rate,
            frozen: self.frozen,
        });
    }

    fn push_step(&mut self) {
        self.updates.push(TickUpdate::Step {
            steps: self.frozen_ticks_to_run,
        });
    }
}

/// The last 100 tick durations, indexed by tick count like vanilla's `tickTimesNanos` (unfilled
/// slots stay 0 and count in the percentiles).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TickSamples {
    nanos: [u64; Self::SIZE],
    aggregated: u64,
}

impl Default for TickSamples {
    fn default() -> Self {
        Self {
            nanos: [0; Self::SIZE],
            aggregated: 0,
        }
    }
}

impl TickSamples {
    const SIZE: usize = 100;

    /// Records the duration of tick `tick_count` (the server's tick counter after the tick).
    pub fn record(&mut self, tick_count: u64, duration: Duration) {
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        let index = usize::try_from(tick_count % Self::SIZE as u64).unwrap_or(0);
        self.aggregated = self
            .aggregated
            .saturating_sub(self.nanos[index])
            .saturating_add(nanos);
        self.nanos[index] = nanos;
    }

    /// `getAverageTickTimeNanos`: the sum over `min(100, max(tick_count, 1))`.
    pub fn average_nanos(&self, tick_count: u64) -> u64 {
        self.aggregated / tick_count.clamp(1, Self::SIZE as u64)
    }

    /// The samples, sorted.
    fn sorted(&self) -> [u64; Self::SIZE] {
        let mut sorted = self.nanos;
        sorted.sort_unstable();
        sorted
    }
}

/// The status line of `/tick query`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TickStatus {
    /// `commands.tick.status.sprinting`.
    Sprinting,
    /// `commands.tick.status.frozen`.
    Frozen,
    /// `commands.tick.status.lagging`: the average tick takes longer than the period.
    Lagging,
    /// `commands.tick.status.running`.
    Running,
}

impl TickStatus {
    /// The translation key.
    pub fn key(self) -> &'static str {
        match self {
            Self::Sprinting => "commands.tick.status.sprinting",
            Self::Frozen => "commands.tick.status.frozen",
            Self::Lagging => "commands.tick.status.lagging",
            Self::Running => "commands.tick.status.running",
        }
    }
}

/// Everything `/tick query` reports, formatted like vanilla (`TickCommand.tickQuery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TickQuery {
    /// The status line.
    pub status: TickStatus,
    /// The rate, `%.1f`.
    pub rate: String,
    /// The average tick time in ms, `%.1f`.
    pub busy_ms: String,
    /// The target tick time in ms, `%.1f`; vanilla shows it only when not sprinting
    /// (`commands.tick.query.rate.running` vs `.sprinting`).
    pub target_ms: String,
    /// P50, P95 and P99 of the 100 samples in ms, `%.1f`
    /// (`commands.tick.query.percentiles`).
    pub percentiles: [String; 3],
    /// The sample count (always 100).
    pub sample_count: usize,
    /// The command result (`(int)` of the rate).
    pub result: i32,
}

impl TickRateManager {
    /// The `/tick query` data for the given tick samples and tick count.
    #[allow(clippy::cast_possible_truncation, reason = "Java (int) of a float")]
    pub fn query(&self, samples: &TickSamples, tick_count: u64) -> TickQuery {
        let average = samples.average_nanos(tick_count);
        let status = if self.is_sprinting() {
            TickStatus::Sprinting
        } else if self.frozen {
            TickStatus::Frozen
        } else if self.nanos_per_tick < average {
            TickStatus::Lagging
        } else {
            TickStatus::Running
        };
        let sorted = samples.sorted();
        let len = sorted.len();
        // `(int) (length * 0.95)` and `(int) (length * 0.99)`.
        let percentiles = [len / 2, len * 95 / 100, len * 99 / 100].map(|i| nanos_to_ms(sorted[i]));
        TickQuery {
            status,
            rate: format_rate(self.tick_rate),
            busy_ms: nanos_to_ms(average),
            target_ms: nanos_to_ms(self.nanos_per_tick),
            percentiles,
            sample_count: len,
            result: self.tick_rate as i32,
        }
    }
}

/// `String.format("%.1f", rate)` of a float rate (`commands.tick.rate.success`, query).
pub(crate) fn format_rate(rate: f32) -> String {
    java_fixed(f64::from(rate), 1)
}

/// `TickCommand.nanosToMilisString`: `(float) nanos / (float) 1e6` formatted `%.1f`.
#[allow(clippy::cast_precision_loss, reason = "Java's (float) long")]
fn nanos_to_ms(nanos: u64) -> String {
    java_fixed(f64::from(nanos as f32 / 1_000_000.0), 1)
}

/// Java's `String.format(Locale.ROOT, "%.<decimals>f", value)`: the shortest decimal form of
/// the double rounded half-up (Java rounds the decimal digits, not the binary value).
pub(crate) fn java_fixed(value: f64, decimals: usize) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let mut digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    // `digits` is d1 d2 d3 ... with the decimal point after `point` digits.
    let mut point = exponent + 1;
    while point < 1 {
        digits.insert(0, 0);
        point += 1;
    }
    let point = usize::try_from(point).unwrap_or(0);
    while digits.len() < point + decimals + 1 {
        digits.push(0);
    }
    let round_up = digits[point + decimals] >= 5;
    digits.truncate(point + decimals);
    let mut point = point;
    if round_up {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, 1);
                point += 1;
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let text = |d: &[u8]| d.iter().map(|d| char::from(b'0' + d)).collect::<String>();
    let mut out = String::new();
    if value.is_sign_negative() {
        out.push('-');
    }
    out.push_str(&text(&digits[..point]));
    if decimals > 0 {
        out.push('.');
        out.push_str(&text(&digits[point..]));
    }
    out
}

// --- the server state's side ------------------------------------------------------------------

impl ServerState {
    /// Before a tick: whether it sprints (`isSprinting() && checkShouldSprintThisTick()`).
    /// A sprint that just ended is reported.
    pub(super) fn check_sprint_tick(&mut self, now: Instant) -> bool {
        if !self.tick_rate.is_sprinting() {
            return false;
        }
        let sprinting = self.tick_rate.check_should_sprint_this_tick(now);
        self.flush_tick_rate();
        sprinting
    }

    /// Broadcasts the queued `ticking_state` / `ticking_step` updates, delivers finished
    /// sprint reports and refreshes the world's copy of the state. Called after every change.
    pub(super) fn flush_tick_rate(&mut self) {
        // Vanilla reports a finished sprint before it restores (and sends) the tick state.
        for report in self.tick_rate.take_reports() {
            self.sprint_finished(&report);
        }
        for update in self.tick_rate.take_updates() {
            match update {
                TickUpdate::State { tick_rate, frozen } => {
                    super::world_state::broadcast(
                        &mut self.players,
                        &TickingState { tick_rate, frozen },
                    );
                }
                TickUpdate::Step { steps } => {
                    super::world_state::broadcast(
                        &mut self.players,
                        &TickingStep {
                            steps: VarInt(steps),
                        },
                    );
                }
            }
        }
        self.world.ticking = self.tick_rate.view();
    }

    /// A finished sprint: vanilla sends the report from the server source with
    /// `broadcast = true`, so the console logs it and online ops get `[Server: ...]` (while
    /// `broadcast-console-to-ops` is on).
    fn sprint_finished(&mut self, report: &SprintReport) {
        let source = self.console_source();
        let message =
            plank_types::TextComponent::translatable_with(SprintReport::KEY, report.args());
        self.deliver_feedback(
            &source,
            super::commands::Feedback::Success {
                message,
                broadcast: true,
            },
            &mut String::new(),
        );
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact rates
mod tests {
    use super::*;

    fn state(rate: f32, frozen: bool) -> TickUpdate {
        TickUpdate::State {
            tick_rate: rate,
            frozen,
        }
    }

    #[test]
    fn defaults_are_vanillas() {
        let manager = TickRateManager::default();
        assert_eq!(manager.tick_rate(), 20.0);
        assert_eq!(manager.nanos_per_tick(), 50_000_000);
        assert_eq!(manager.millis_per_tick(), 50.0);
        assert!(manager.runs_normally());
        assert!(!manager.is_frozen() && !manager.is_sprinting() && !manager.is_stepping_forward());
        let view = TickingView::default();
        assert_eq!(
            view.state_packet(),
            TickingState {
                tick_rate: 20.0,
                frozen: false
            }
        );
        assert_eq!(view.step_packet(), TickingStep { steps: VarInt(0) });
    }

    #[test]
    fn rate_is_clamped_and_sets_the_period() {
        let mut manager = TickRateManager::default();
        manager.set_tick_rate(0.5);
        assert_eq!(manager.tick_rate(), 1.0);
        assert_eq!(manager.nanos_per_tick(), 1_000_000_000);
        manager.set_tick_rate(3.0);
        // (long) (1e9 / 3.0) truncates.
        assert_eq!(manager.nanos_per_tick(), 333_333_333);
        manager.set_tick_rate(10_000.0);
        assert_eq!(manager.period(), Duration::from_micros(100));
        assert_eq!(
            manager.take_updates(),
            [state(1.0, false), state(3.0, false), state(10_000.0, false)]
        );
        assert!(manager.take_updates().is_empty());
    }

    #[test]
    fn freezing_stops_game_elements_from_the_next_tick() {
        let mut manager = TickRateManager::default();
        manager.set_frozen(true);
        assert!(manager.runs_normally(), "until the next tick starts");
        manager.tick();
        assert!(!manager.runs_normally());
        // Re-freezing still broadcasts.
        manager.set_frozen(true);
        assert_eq!(
            manager.take_updates(),
            [state(20.0, true), state(20.0, true)]
        );
        manager.set_frozen(false);
        manager.tick();
        assert!(manager.runs_normally());
    }

    #[test]
    fn stepping_runs_exactly_n_ticks_while_frozen() {
        let mut manager = TickRateManager::default();
        assert!(!manager.step_game_if_paused(3), "not frozen");
        assert!(!manager.stop_stepping());
        manager.set_frozen(true);
        manager.take_updates();
        assert!(manager.step_game_if_paused(3));
        assert_eq!(manager.take_updates(), [TickUpdate::Step { steps: 3 }]);
        let mut ran = 0;
        for _ in 0..10 {
            manager.tick();
            if manager.runs_normally() {
                ran += 1;
            }
        }
        assert_eq!(ran, 3);
        assert!(!manager.is_stepping_forward());
        // Steps stop on request, with a step update.
        manager.step_game_if_paused(5);
        manager.tick();
        assert!(manager.stop_stepping());
        assert_eq!(
            manager.take_updates(),
            [TickUpdate::Step { steps: 5 }, TickUpdate::Step { steps: 0 }]
        );
        manager.tick();
        assert!(!manager.runs_normally());
    }

    #[test]
    fn sprint_runs_its_ticks_then_reports_and_restores_the_frozen_state() {
        let mut manager = TickRateManager::default();
        manager.set_frozen(true);
        manager.tick();
        manager.take_updates();
        assert!(!manager.request_game_to_sprint(3));
        assert!(manager.is_sprinting());
        assert_eq!(manager.take_updates(), [state(20.0, false)]);

        let start = Instant::now();
        let mut sprinted = 0;
        for i in 0..10u64 {
            if !manager.is_sprinting() {
                break;
            }
            // The loop checks before the tick; the first check still sees the frozen tick.
            let now = start + Duration::from_millis(i);
            if manager.check_should_sprint_this_tick(now) {
                sprinted += 1;
                manager.tick();
                manager.end_tick_work(now + Duration::from_millis(2));
            } else {
                manager.tick();
            }
        }
        assert_eq!(sprinted, 3);
        assert!(!manager.is_sprinting());
        assert!(manager.is_frozen(), "back to frozen");
        assert_eq!(manager.take_updates(), [state(20.0, true)]);
        // Three ticks of 2 ms: 500 ticks per second, 2.00 ms per tick.
        assert_eq!(
            manager.take_reports(),
            [SprintReport {
                ticks_per_second: 500,
                ms_per_tick: "2.00".to_owned()
            }]
        );
    }

    #[test]
    fn a_frozen_tick_does_not_consume_sprint_ticks() {
        let mut manager = TickRateManager::default();
        manager.set_frozen(true);
        manager.tick();
        manager.request_game_to_sprint(1);
        // runGameElements is still false from the frozen tick.
        assert!(!manager.check_should_sprint_this_tick(Instant::now()));
        manager.tick();
        assert!(manager.check_should_sprint_this_tick(Instant::now()));
    }

    #[test]
    fn stopping_or_interrupting_a_sprint() {
        let mut manager = TickRateManager::default();
        assert!(!manager.stop_sprinting());
        manager.request_game_to_sprint(100);
        assert!(manager.request_game_to_sprint(50), "interrupted");
        assert!(
            manager.take_reports().is_empty(),
            "no report on interruption"
        );
        manager.check_should_sprint_this_tick(Instant::now());
        assert!(manager.stop_sprinting());
        let report = manager.take_reports();
        assert_eq!(report.len(), 1);
        // One tick completed with no time recorded: max(1 ns) -> 1e-6 ms per tick.
        assert_eq!(report[0].ms_per_tick, "0.00");
        assert_eq!(report[0].ticks_per_second, 1_000_000_000);
        assert!(!manager.is_sprinting());
        // Stopped before any tick: the period is reported.
        manager.request_game_to_sprint(10);
        manager.stop_sprinting();
        assert_eq!(manager.take_reports()[0].ms_per_tick, "50.00");
    }

    #[test]
    fn freeze_command_stops_sprints_and_steps() {
        let mut manager = TickRateManager::default();
        manager.request_game_to_sprint(10);
        manager.check_should_sprint_this_tick(Instant::now());
        manager.take_updates();
        manager.freeze_command(true);
        assert!(manager.is_frozen() && !manager.is_sprinting());
        assert_eq!(manager.take_reports().len(), 1);
        // The sprint's end restores "not frozen", then the freeze.
        assert_eq!(
            manager.take_updates(),
            [state(20.0, false), state(20.0, true)]
        );
        manager.step_game_if_paused(4);
        manager.freeze_command(true);
        assert!(!manager.is_stepping_forward());
        manager.freeze_command(false);
        assert!(!manager.is_frozen());
    }

    #[test]
    fn query_reports_like_vanilla() {
        let mut samples = TickSamples::default();
        for tick in 1..=10u64 {
            samples.record(tick, Duration::from_millis(tick));
        }
        let mut manager = TickRateManager::default();
        let query = manager.query(&samples, 10);
        assert_eq!(query.status, TickStatus::Running);
        assert_eq!(query.rate, "20.0");
        assert_eq!(query.busy_ms, "5.5");
        assert_eq!(query.target_ms, "50.0");
        // 90 zero slots: P50 is 0, P95 slot 95 is 6 ms, P99 slot 99 is 10 ms.
        assert_eq!(query.percentiles, ["0.0", "6.0", "10.0"]);
        assert_eq!(query.sample_count, 100);
        assert_eq!(query.result, 20);
        manager.set_tick_rate(200.0);
        assert_eq!(manager.query(&samples, 10).status, TickStatus::Lagging);
        manager.set_frozen(true);
        assert_eq!(manager.query(&samples, 10).status, TickStatus::Frozen);
        manager.request_game_to_sprint(5);
        assert_eq!(manager.query(&samples, 10).status, TickStatus::Sprinting);
        // The ring overwrites by tick count.
        samples.record(110, Duration::from_millis(100));
        assert_eq!(
            samples.average_nanos(110),
            (55 - 10 + 100) * 1_000_000 / 100
        );
        assert_eq!(TickStatus::Lagging.key(), "commands.tick.status.lagging");
    }

    #[test]
    fn java_fixed_rounds_the_shortest_decimal_half_up() {
        assert_eq!(java_fixed(20.0, 1), "20.0");
        assert_eq!(java_fixed(0.125, 2), "0.13");
        assert_eq!(
            java_fixed(2.675, 2),
            "2.68",
            "Java rounds the decimal digits"
        );
        assert_eq!(java_fixed(0.05, 1), "0.1");
        assert_eq!(java_fixed(9.96, 1), "10.0");
        assert_eq!(java_fixed(0.0, 2), "0.00");
        assert_eq!(java_fixed(-1.25, 1), "-1.3");
        assert_eq!(java_fixed(1e-6, 2), "0.00");
        assert_eq!(java_fixed(123_456.0, 0), "123456");
        assert_eq!(java_fixed(f64::NAN, 1), "NaN");
        assert_eq!(format_rate(0.1), "0.1");
        assert_eq!(format_rate(10_000.0), "10000.0");
        assert_eq!(nanos_to_ms(333_333_333), "333.3");
    }
}
