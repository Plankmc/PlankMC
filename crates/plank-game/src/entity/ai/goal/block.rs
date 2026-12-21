//! `RemoveBlockGoal` (M11a design §5 GL, A5): `MoveToBlockGoal`'s search and walk, and the
//! removal with Paper's `entity.interact` hook. The zombie's turtle-egg variant
//! (`ZombieAttackTurtleEggGoal`) adds its sounds and a 1.14 block reach.

use plank_types::BlockPos;

use super::target::within_home;
use super::{Flags, JUMP, MOVE, reduced_tick_delay};
use crate::entity::ai::AiCx;
use crate::entity::mob::MobCtx;
use crate::hooks::{Decision, EntityInteract};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;

/// Draw a stay length for a block goal: the first draw sizes the range of the
/// second (draw order matters), each lifted by 1200.
pub fn stay_ticks(random: &mut JavaRandom) -> i32 {
    let outer_range = random.next_int(1200) + 1200;
    random.next_int(outer_range) + 1200
}

/// `RemoveBlockGoal` of the turtle egg (the only one in M11a), as `ZombieAttackTurtleEggGoal`
/// when `zombie`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoveBlockGoal {
    /// The zombie's subclass: its sounds and reach.
    pub zombie: bool,
    /// The block removed (`blockToRemove`).
    pub block: &'static str,
    /// `speedModifier`.
    pub speed: f64,
    /// `searchRange` (24).
    pub search_range: i32,
    /// `verticalSearchRange`.
    pub vertical_search_range: i32,
    /// `verticalSearchStart`.
    pub vertical_search_start: i32,
    /// `nextStartTick`.
    pub next_start_tick: i32,
    /// `tryTicks`.
    pub try_ticks: i32,
    /// `maxStayTicks`.
    pub max_stay_ticks: i32,
    /// `blockPos`.
    pub block_pos: BlockPos,
    /// `reachedTarget`.
    pub reached_target: bool,
    /// `ticksSinceReachedGoal`.
    pub ticks_since_reached_goal: i32,
}

impl Default for RemoveBlockGoal {
    fn default() -> Self {
        Self::zombie_turtle_egg(1.0, 3)
    }
}

impl RemoveBlockGoal {
    /// `new Zombie.ZombieAttackTurtleEggGoal(mob, speed, verticalSearchRange)`.
    pub fn zombie_turtle_egg(speed: f64, vertical_search_range: i32) -> Self {
        Self {
            zombie: true,
            block: "minecraft:turtle_egg",
            speed,
            search_range: 24,
            vertical_search_range,
            vertical_search_start: 0,
            next_start_tick: 0,
            try_ticks: 0,
            max_stay_ticks: 0,
            block_pos: BlockPos::new(0, 0, 0),
            reached_target: false,
            ticks_since_reached_goal: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | JUMP
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        if self.zombie {
            "ZombieAttackTurtleEggGoal"
        } else {
            "RemoveBlockGoal"
        }
    }

    fn is_block(&self, state: u16) -> bool {
        // Block names are unique: the block's own state range answers without a name
        // comparison.
        block_range(self.block)
            .is_some_and(|(first, count)| state >= first && usize::from(state - first) < count)
    }

    /// `isValidTarget`: in a loaded chunk, the block with air in the two blocks above it.
    fn is_valid_target(&self, mob: &MobCtx<'_>, pos: BlockPos) -> bool {
        let world = &*mob.world;
        let above = |dy: i32| world.state(BlockPos::new(pos.x, pos.y + dy, pos.z));
        world
            .state_if_loaded(pos)
            .is_some_and(|state| self.is_block(state))
            && plank_data::blocks::is_air(above(1))
            && plank_data::blocks::is_air(above(2))
    }

    /// `findNearestBlock`: rings of growing radius around the block below the mob, layers
    /// in the order `0, 1, -1, 2, ...` from the vertical start, `x` and `z` alternating
    /// outward; the first valid target inside the home.
    fn find_nearest_block(&mut self, mob: &MobCtx<'_>) -> bool {
        let origin = mob.base().block_pos();
        let states = self.prefetch(mob, origin);
        let mut y = self.vertical_search_start;
        while y <= self.vertical_search_range {
            for r in 0..self.search_range {
                let mut x = 0;
                while x <= r {
                    let mut z = if x < r && x > -r { r } else { 0 };
                    while z <= r {
                        let pos = BlockPos::new(origin.x + x, origin.y + y - 1, origin.z + z);
                        // Both tests are pure: the cheaper block test goes first.
                        let valid = match states.as_ref().and_then(|states| states.raw(pos)) {
                            // Buffered: an unloaded position or another block fails at once.
                            Some(raw) => {
                                raw != UNLOADED
                                    && u16::try_from(raw).is_ok_and(|state| self.is_block(state))
                                    && self.is_valid_target(mob, pos)
                            }
                            None => self.is_valid_target(mob, pos),
                        };
                        if valid && within_home(mob, pos) {
                            self.block_pos = pos;
                            return true;
                        }
                        z = if z > 0 { -z } else { 1 - z };
                    }
                    x = if x > 0 { -x } else { 1 - x };
                }
            }
            y = if y > 0 { -y } else { 1 - y };
        }
        false
    }

    /// The loaded states of the whole search volume, read in one pass over the chunks (the
    /// search visits every position of it when no block is found, the usual case); `None`
    /// when the volume is too large to buffer.
    fn prefetch(&self, mob: &MobCtx<'_>, origin: BlockPos) -> Option<SearchStates> {
        let reach = self.search_range - 1;
        let vertical = self
            .vertical_search_range
            .max(self.vertical_search_start.abs());
        if reach < 0 || vertical < 0 {
            return None;
        }
        let side = usize::try_from(2 * reach + 1).ok()?;
        let layers = usize::try_from(2 * vertical + 1).ok()?;
        let len = side.checked_mul(side)?.checked_mul(layers)?;
        if len > SEARCH_BUFFER_LIMIT {
            return None;
        }
        let min = BlockPos::new(origin.x - reach, origin.y - vertical - 1, origin.z - reach);
        let mut states = SearchStates {
            min,
            side,
            layers,
            states: vec![UNLOADED; len],
        };
        let max = BlockPos::new(origin.x + reach, origin.y + vertical - 1, origin.z + reach);
        mob.world.for_each_state(min, max, &mut |pos, state| {
            if let Some(index) = states.index(pos) {
                states.states[index] = u32::from(state);
            }
        });
        Some(states)
    }

    /// `canUse`: `mob_griefing`; the start delay counts down; a found block waits
    /// `reducedTickDelay(20)` before the next search, a failed search
    /// `reducedTickDelay(200 + E.nextInt(200))` (the draw after the search).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !cx.mob.rules().mob_griefing {
            return false;
        }
        if self.next_start_tick > 0 {
            self.next_start_tick -= 1;
            return false;
        }
        // The search and its delay are one outcome: a found block waits the
        // short delay, and only a failed search draws for the long delay.
        let mut search_outcome = || {
            if self.find_nearest_block(cx.mob) {
                self.next_start_tick = reduced_tick_delay(20);
                true
            } else {
                self.next_start_tick = reduced_tick_delay(200 + cx.mob.e().next_int(200));
                false
            }
        };
        search_outcome()
    }

    /// `canContinueToUse`: within the give-up and stay times, the block still there.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.try_ticks >= -self.max_stay_ticks
            && self.try_ticks <= 1200
            && self.is_valid_target(cx.mob, self.block_pos)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: walks onto the block; the stay time
    /// `E.nextInt(E.nextInt(1200) + 1200) + 1200`; the reached counter reset.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = self.block_pos;
        cx.nav.move_to_pos(
            cx.mob,
            f64::from(target.x) + 0.5,
            f64::from(target.y + 1),
            f64::from(target.z) + 0.5,
            self.speed,
        );
        self.try_ticks = 0;
        self.max_stay_ticks = stay_ticks(cx.mob.e());
        self.ticks_since_reached_goal = 0;
    }

    /// `stop`: Paper forgets the block; the fall distance becomes 1.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.block_pos = BlockPos::new(0, 0, 0);
        cx.mob.base_mut().fall_distance = 1.0;
    }

    fn accepted_distance(&self) -> f64 {
        if self.zombie { 1.14 } else { 1.0 }
    }

    /// `tick`: the walk to the block above the target (repath every 40 try ticks), then on
    /// the block the hopping, the progress sound every 6 ticks, and after 60 ticks the
    /// `entity.interact` hook and the removal.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.walk(cx);
        let mob_pos = cx.mob.base().block_pos();
        let eat = self.pos_with_block(cx.mob, mob_pos);
        let Some(eat) = eat.filter(|_| self.reached_target) else {
            return;
        };
        if self.ticks_since_reached_goal > 0 {
            cx.mob.base_mut().motion.y = 0.3;
            // The egg crumbs: three float draws for the particle spread.
            for _ in 0..3 {
                cx.mob.e().next_float();
            }
        }
        if self.ticks_since_reached_goal % 2 == 0 {
            cx.mob.base_mut().motion.y = -0.3;
            // 26.4: a silent zombie stamps quietly and draws no pitch.
            let silent = cx.mob.base().silent
                && plank_data::game_data::current() == plank_data::GameVersion::V26_4;
            if self.ticks_since_reached_goal % 6 == 0 && self.zombie && !silent {
                let pitch = 0.9 + cx.mob.e().next_float() * 0.2;
                block_sound(
                    cx.mob,
                    self.block_pos,
                    "minecraft:entity.zombie.destroy_egg",
                    SoundSource::Hostile,
                    0.5,
                    pitch,
                );
            }
        }
        if self.ticks_since_reached_goal > 60 {
            let state = cx.mob.world.state(eat);
            let event = EntityInteract {
                entity: cx.mob.id,
                pos: eat,
                state,
            };
            let hooks = cx.mob.hooks();
            let scope = cx.mob.world.context_ref().hook_scope();
            if matches!(
                hooks.ask(|hooks| hooks.entity_interact(scope, &event)),
                Decision::Cancel
            ) {
                self.ticks_since_reached_goal += 1;
                return;
            }
            cx.mob
                .set_block(eat, crate::world::fluid_block(state), UpdateFlags::ALL);
            // The poof: twenty particles, three gaussian draws each.
            for _ in 0..60 {
                cx.mob.e().next_gaussian();
            }
            // 26.4 `Zombie.ZombieAttackTurtleEggGoal`: no sound and no pitch draw for a
            // silent zombie; 26.3 does both.
            let silent = cx.mob.base().silent
                && plank_data::game_data::current() == plank_data::GameVersion::V26_4;
            if self.zombie && !silent {
                let pitch = 0.9 + cx.mob.l().next_float() * 0.2;
                block_sound(
                    cx.mob,
                    eat,
                    "minecraft:entity.turtle.egg_break",
                    SoundSource::Blocks,
                    0.7,
                    pitch,
                );
            }
        }
        self.ticks_since_reached_goal += 1;
    }

    /// `MoveToBlockGoal.tick`.
    fn walk(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = BlockPos::new(self.block_pos.x, self.block_pos.y + 1, self.block_pos.z);
        let pos = cx.mob.base().pos;
        let (dx, dy, dz) = (
            f64::from(target.x) + 0.5 - pos.x,
            f64::from(target.y) + 0.5 - pos.y,
            f64::from(target.z) + 0.5 - pos.z,
        );
        let reach = self.accepted_distance();
        if dx * dx + dy * dy + dz * dz < reach * reach {
            self.reached_target = true;
            self.try_ticks -= 1;
        } else {
            self.reached_target = false;
            self.try_ticks += 1;
            if self.try_ticks % 40 == 0 {
                cx.nav.move_to_pos(
                    cx.mob,
                    f64::from(target.x) + 0.5,
                    f64::from(target.y),
                    f64::from(target.z) + 0.5,
                    self.speed,
                );
            }
        }
    }

    /// `getPosWithBlock`: the mob's block, or the first of below, west, east, north, south,
    /// two below holding the block (unloaded chunks skipped, Paper).
    fn pos_with_block(&self, mob: &MobCtx<'_>, pos: BlockPos) -> Option<BlockPos> {
        let holds = |at: BlockPos| {
            mob.world
                .state_if_loaded(at)
                .is_some_and(|state| self.is_block(state))
        };
        if holds(pos) {
            return Some(pos);
        }
        [
            BlockPos::new(pos.x, pos.y - 1, pos.z),
            BlockPos::new(pos.x - 1, pos.y, pos.z),
            BlockPos::new(pos.x + 1, pos.y, pos.z),
            BlockPos::new(pos.x, pos.y, pos.z - 1),
            BlockPos::new(pos.x, pos.y, pos.z + 1),
            BlockPos::new(pos.x, pos.y - 2, pos.z),
        ]
        .into_iter()
        .find(|at| holds(*at))
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `level.playSound(null, pos, sound, source, volume, pitch)` at the block's centre.
fn block_sound(
    mob: &mut MobCtx<'_>,
    pos: BlockPos,
    name: &str,
    source: SoundSource,
    volume: f32,
    pitch: f32,
) {
    let Some(sound) = crate::combat::attack::sound_id(name) else {
        return;
    };
    mob.world.context().events.push(WorldEvent::Sound {
        sound,
        source,
        pos: [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ],
        volume,
        pitch,
        except: None,
    });
}

/// The most positions [`RemoveBlockGoal::prefetch`] buffers.
const SEARCH_BUFFER_LIMIT: usize = 1 << 20;
/// A position of [`SearchStates`] in an unloaded chunk.
const UNLOADED: u32 = u32::MAX;

/// The states of a search volume (X, then Z, then Y), `UNLOADED` where not loaded.
struct SearchStates {
    min: BlockPos,
    side: usize,
    layers: usize,
    states: Vec<u32>,
}

impl SearchStates {
    fn index(&self, pos: BlockPos) -> Option<usize> {
        let x = usize::try_from(pos.x - self.min.x).ok()?;
        let y = usize::try_from(pos.y - self.min.y).ok()?;
        let z = usize::try_from(pos.z - self.min.z).ok()?;
        (x < self.side && z < self.side && y < self.layers)
            .then(|| (y * self.side + z) * self.side + x)
    }

    /// The buffered state at `pos` (`UNLOADED` in an unloaded chunk); `None` outside the
    /// volume.
    fn raw(&self, pos: BlockPos) -> Option<u32> {
        Some(self.states[self.index(pos)?])
    }
}

/// The first state and the state count of the block named `name`, remembered for the last
/// name asked (by address: a `'static` name never changes), as the search asks thousands of
/// times for the same block.
fn block_range(name: &'static str) -> Option<(u16, usize)> {
    type Last = Option<((usize, usize), Option<(u16, usize)>)>;
    thread_local! {
        static LAST: std::cell::Cell<Last> = const { std::cell::Cell::new(None) };
    }
    let key = (name.as_ptr() as usize, name.len());
    LAST.with(|last| {
        if let Some((at, range)) = last.get()
            && at == key
        {
            return range;
        }
        let range = plank_data::blocks::block(name).map(|b| (b.first_state, b.state_count()));
        last.set(Some((key, range)));
        range
    })
}

#[cfg(test)]
#[path = "block_tests.rs"]
mod tests;
