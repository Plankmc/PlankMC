//! The turtle's own goals (M11d TT): [`TurtleGoal`] has one variant per vanilla inner goal
//! and the same method set as a `GoalKind` entry, so wiring it into the shared selector is
//! one wrapper variant.
//!
//! Implemented here: `TurtlePanicGoal`, `TurtleBreedGoal`, `TurtleLayEggGoal` and
//! `TurtleGoToWaterGoal` (both `MoveToBlockGoal`s through [`MoveToBlock`]),
//! `TurtleGoHomeGoal`, `TurtleTravelGoal` and `TurtleRandomStrollGoal`.
//!
//! Draws are on the entity random `E` in vanilla's order; the egg's sound pitch and the egg
//! count use the level random `L` and `E` as vanilla does. Known gaps: the Paper turtle
//! events, `hasChunksAt` approximated by the four corner chunks, and the turtle navigation's
//! `isStableDestination` override.

use plank_types::{BlockPos, Vec3};

use super::{closer, data, in_water, set};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::goal::{
    Flags, GoalKind, JUMP, MOVE, adjusted_tick_delay,
    animal::{BreedGoal, TemptGoal},
    look::LookAtPlayerGoal,
    movement::RandomStrollGoal,
    reduced_tick_delay,
    target::EntityClass,
};
use crate::entity::ai::navigation::{bottom_center, containing};
use crate::entity::ai::random_pos;
use crate::entity::mob::MobCtx;
use crate::hooks::{Decision, EntityChangeBlock, TurtleGoHome, TurtleLayEgg, TurtleStartDigging};
use crate::loot::random::RandomSource;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// One turtle goal.
#[derive(Debug, Clone, PartialEq)]
pub enum TurtleGoal {
    /// `TurtlePanicGoal`.
    Panic(Panic),
    /// `TurtleBreedGoal`.
    Breed(Breed),
    /// `TurtleLayEggGoal`.
    LayEgg(LayEgg),
    /// `TurtleGoToWaterGoal`.
    GoToWater(GoToWater),
    /// `TurtleGoHomeGoal`.
    GoHome(GoHome),
    /// `TurtleTravelGoal`.
    Travel(Travel),
    /// `TurtleRandomStrollGoal`.
    RandomStroll(RandomStroll),
}

impl TurtleGoal {
    /// `registerGoals` in insertion order.
    pub fn register_all(ai: &mut crate::entity::ai::MobAi) {
        let goals = &mut ai.goals;
        goals.add(0, GoalKind::Turtle(TurtleGoal::Panic(Panic::default())));
        goals.add(1, GoalKind::Turtle(TurtleGoal::Breed(Breed::new(1.0))));
        goals.add(1, GoalKind::Turtle(TurtleGoal::LayEgg(LayEgg::new(1.0))));
        goals.add(
            2,
            GoalKind::Tempt(TemptGoal::for_tag(1.1, "minecraft:turtle_food", false)),
        );
        goals.add(
            3,
            GoalKind::Turtle(TurtleGoal::GoToWater(GoToWater::default())),
        );
        goals.add(4, GoalKind::Turtle(TurtleGoal::GoHome(GoHome::new(1.0))));
        goals.add(7, GoalKind::Turtle(TurtleGoal::Travel(Travel::new(1.0))));
        goals.add(
            8,
            GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
        );
        goals.add(
            9,
            GoalKind::Turtle(TurtleGoal::RandomStroll(RandomStroll::default())),
        );
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Panic(goal) => goal.flags(),
            Self::Breed(goal) => goal.flags(),
            Self::LayEgg(goal) => goal.flags(),
            Self::GoToWater(goal) => goal.flags(),
            Self::GoHome(goal) => goal.flags(),
            Self::Travel(goal) => goal.flags(),
            Self::RandomStroll(goal) => goal.flags(),
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Panic(goal) => goal.java_name(),
            Self::Breed(goal) => goal.java_name(),
            Self::LayEgg(goal) => goal.java_name(),
            Self::GoToWater(goal) => goal.java_name(),
            Self::GoHome(goal) => goal.java_name(),
            Self::Travel(goal) => goal.java_name(),
            Self::RandomStroll(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Panic(goal) => goal.can_use(cx),
            Self::Breed(goal) => goal.can_use(cx),
            Self::LayEgg(goal) => goal.can_use(cx),
            Self::GoToWater(goal) => goal.can_use(cx),
            Self::GoHome(goal) => goal.can_use(cx),
            Self::Travel(goal) => goal.can_use(cx),
            Self::RandomStroll(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Panic(goal) => goal.can_continue(cx),
            Self::Breed(goal) => goal.can_continue(cx),
            Self::LayEgg(goal) => goal.can_continue(cx),
            Self::GoToWater(goal) => goal.can_continue(cx),
            Self::GoHome(goal) => goal.can_continue(cx),
            Self::Travel(goal) => goal.can_continue(cx),
            Self::RandomStroll(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::Panic(goal) => goal.is_interruptable(),
            Self::Breed(goal) => goal.is_interruptable(),
            Self::LayEgg(goal) => goal.is_interruptable(),
            Self::GoToWater(goal) => goal.is_interruptable(),
            Self::GoHome(goal) => goal.is_interruptable(),
            Self::Travel(goal) => goal.is_interruptable(),
            Self::RandomStroll(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Panic(goal) => goal.start(cx),
            Self::Breed(goal) => goal.start(cx),
            Self::LayEgg(goal) => goal.start(cx),
            Self::GoToWater(goal) => goal.start(cx),
            Self::GoHome(goal) => goal.start(cx),
            Self::Travel(goal) => goal.start(cx),
            Self::RandomStroll(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Panic(goal) => goal.stop(cx),
            Self::Breed(goal) => goal.stop(cx),
            Self::LayEgg(goal) => goal.stop(cx),
            Self::GoToWater(goal) => goal.stop(cx),
            Self::GoHome(goal) => goal.stop(cx),
            Self::Travel(goal) => goal.stop(cx),
            Self::RandomStroll(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Panic(goal) => goal.tick(cx),
            Self::Breed(goal) => goal.tick(cx),
            Self::LayEgg(goal) => goal.tick(cx),
            Self::GoToWater(goal) => goal.tick(cx),
            Self::GoHome(goal) => goal.tick(cx),
            Self::Travel(goal) => goal.tick(cx),
            Self::RandomStroll(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Panic(goal) => goal.requires_update_every_tick(),
            Self::Breed(goal) => goal.requires_update_every_tick(),
            Self::LayEgg(goal) => goal.requires_update_every_tick(),
            Self::GoToWater(goal) => goal.requires_update_every_tick(),
            Self::GoHome(goal) => goal.requires_update_every_tick(),
            Self::Travel(goal) => goal.requires_update_every_tick(),
            Self::RandomStroll(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `registerGoals` of the turtle: its own goals, the tempt, the look and the stroll (no
/// `FloatGoal`, like vanilla's turtle).
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, _type_id: i32) {
    TurtleGoal::register_all(ai);
}

/// The shared `MoveToBlockGoal` state of the two block goals.
#[derive(Debug, Clone, PartialEq)]
pub struct MoveToBlock {
    /// `speedModifier`.
    pub speed: f64,
    /// `searchRange`.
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
}

impl MoveToBlock {
    /// `new MoveToBlockGoal(mob, speed, searchRange)`.
    pub fn new(speed: f64, search_range: i32) -> Self {
        Self {
            speed,
            search_range,
            vertical_search_range: 4,
            vertical_search_start: 0,
            next_start_tick: 0,
            try_ticks: 0,
            max_stay_ticks: 0,
            block_pos: BlockPos::new(0, 0, 0),
            reached_target: false,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | JUMP
    }

    /// `nextStartTick`: half of 200 + nextInt(200).
    fn restart_delay(cx: &mut AiCx<'_, '_>) -> i32 {
        let draw = cx.mob.e().next_int(200);
        reduced_tick_delay(200 + draw)
    }

    /// The `MoveToBlockGoal` canUse: the restart timer, then the nearest block.
    pub fn can_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        is_goal_block: impl Fn(&mut AiCx<'_, '_>, BlockPos) -> bool,
    ) -> bool {
        match self.next_start_tick {
            // While the timer runs the goal refuses, without taking an interval draw.
            ticks_left if ticks_left > 0 => {
                self.next_start_tick = ticks_left - 1;
                false
            }
            _ => {
                self.next_start_tick = Self::restart_delay(cx);
                self.search_for_target_block(cx, is_goal_block)
            }
        }
    }

    /// `findNearestBlock`: the rings and layers in vanilla's order.
    fn search_for_target_block(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        mut is_goal_block: impl FnMut(&mut AiCx<'_, '_>, BlockPos) -> bool,
    ) -> bool {
        let origin = cx.mob.base().block_pos();
        let mut y = self.vertical_search_start;
        while y <= self.vertical_search_range {
            for r in 0..self.search_range {
                let mut x = 0;
                while x <= r {
                    let mut z = if x < r && x > -r { r } else { 0 };
                    while z <= r {
                        let pos = BlockPos::new(origin.x + x, origin.y + y - 1, origin.z + z);
                        if crate::entity::ai::goal::target::within_home(cx.mob, pos)
                            && is_goal_block(cx, pos)
                        {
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

    /// `MoveToBlockGoal.canContinueToUse`.
    pub fn can_continue(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        valid: impl Fn(&mut AiCx<'_, '_>, BlockPos) -> bool,
    ) -> bool {
        self.try_ticks >= -self.max_stay_ticks
            && self.try_ticks <= 1200
            && valid(cx, self.block_pos)
    }

    /// `MoveToBlockGoal.start`: walks to the block and rolls the stay cap.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let goal_block = self.block_pos;
        // The walk ends at the centre of the block's top face.
        let above_block = BlockPos::new(goal_block.x, goal_block.y + 1, goal_block.z);
        let destination = Vec3::new(
            f64::from(above_block.x) + 0.5,
            f64::from(above_block.y),
            f64::from(above_block.z) + 0.5,
        );
        cx.nav.move_to_pos(
            cx.mob,
            destination.x,
            destination.y,
            destination.z,
            self.speed,
        );
        self.try_ticks = 0;
        self.max_stay_ticks = Self::roll_stay_cap(cx);
    }

    /// The stay cap roll: a first draw within 1200 widens the bound of the second,
    /// and the result is raised by 1200. Draw order matters.
    fn roll_stay_cap(cx: &mut AiCx<'_, '_>) -> i32 {
        let first_roll = cx.mob.e().next_int(1200);
        let widened_bound = first_roll + 1200;
        cx.mob.e().next_int(widened_bound) + 1200
    }

    /// `MoveToBlockGoal.tick`: the walk and the reached-target bookkeeping.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, recalculate_every: i32) {
        let above = BlockPos::new(self.block_pos.x, self.block_pos.y + 1, self.block_pos.z);
        let center = Vec3::new(
            f64::from(above.x) + 0.5,
            f64::from(above.y) + 0.5,
            f64::from(above.z) + 0.5,
        );
        if closer_to(center, cx.mob.base().pos) {
            self.reached_target = true;
            self.try_ticks -= 1;
        } else {
            self.reached_target = false;
            self.try_ticks += 1;
            if recalculate_every > 0 && self.try_ticks % recalculate_every == 0 {
                cx.nav.move_to_pos(
                    cx.mob,
                    f64::from(above.x) + 0.5,
                    f64::from(above.y),
                    f64::from(above.z) + 0.5,
                    self.speed,
                );
            }
        }
    }
}

/// `!block.closerToCenterThan(pos, 1.0)` for the reached-target check (`acceptedDistance`).
fn closer_to(center: Vec3, pos: Vec3) -> bool {
    let (dx, dy, dz) = (center.x - pos.x, center.y - pos.y, center.z - pos.z);
    dx * dx + dy * dy + dz * dz < 1.0
}

/// `TurtlePanicGoal`: panic, toward water within 7 first, else a random position.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Panic {
    /// `posX`, `posY`, `posZ`.
    pub pos: Vec3,
    /// `isRunning`.
    pub running: bool,
}

/// `DamageTypeTags.PANIC_CAUSES`.
const PANIC_CAUSES: &str = "minecraft:panic_causes";

impl Panic {
    /// `speedModifier`.
    const SPEED: f64 = 1.2;

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "TurtlePanicGoal"
    }

    /// `canUse`: a panic cause; water within 7 when the mob's block has no collision; else
    /// `DefaultRandomPos(5, 4)`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let now = cx.mob.game_time();
        let panics = cx
            .mob
            .mob()
            .living
            .last_damage
            .as_ref()
            .is_some_and(|(source, stamp)| now - stamp <= 40 && source.is_tagged(PANIC_CAUSES));
        if !panics {
            return false;
        }
        if let Some(water) = water_within(cx.mob, 7) {
            self.pos = Vec3::new(f64::from(water.x), f64::from(water.y), f64::from(water.z));
            return true;
        }
        let Some(pos) = random_pos::default_pos(cx.mob, &*cx.nav, 5, 4) else {
            return false;
        };
        self.pos = pos;
        true
    }

    /// `canContinueToUse`: the navigation is not done.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Vec3 { x, y, z } = self.pos;
        cx.nav.move_to_pos(cx.mob, x, y, z, Self::SPEED);
        self.running = true;
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.running = false;
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The first water block within `xz` by manhattan distance, nothing when the mob's block has
/// a collision shape (`PanicGoal.lookForWater`).
fn water_within(mob: &MobCtx<'_>, xz: i32) -> Option<BlockPos> {
    let origin = mob.base().block_pos();
    let state = mob.world.state(origin);
    if plank_data::physics::state(state)
        .is_some_and(|physics| !physics.collision_shape().is_empty())
    {
        return None;
    }
    let mut candidates = Vec::new();
    for x in -xz..=xz {
        for y in -1_i32..=1 {
            for z in -xz..=xz {
                let pos = BlockPos::new(origin.x + x, origin.y + y, origin.z + z);
                let distance = x.abs() + y.abs() + z.abs();
                if distance <= xz {
                    candidates.push((distance, pos));
                }
            }
        }
    }
    candidates.sort_by_key(|(distance, pos)| (*distance, pos.x, pos.y, pos.z));
    candidates
        .into_iter()
        .map(|(_, pos)| pos)
        .find(|pos| is_water_block(mob.world.as_dyn(), *pos))
}

/// `level.getBlockState(pos).is(Blocks.WATER)`: a water block.
fn is_water_block(world: &dyn crate::world::BlockWorld, pos: BlockPos) -> bool {
    crate::blocks::families::state::name(world.state(pos)) == "minecraft:water"
}

/// `TurtleBreedGoal`: the breed goal gated on no egg.
#[derive(Debug, Clone, PartialEq)]
pub struct Breed {
    /// The shared breed goal.
    pub breed: BreedGoal,
}

impl Breed {
    /// `new TurtleBreedGoal(turtle, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            breed: BreedGoal::new(speed),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.breed.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "TurtleBreedGoal"
    }

    /// `canUse`: the breed goal and no egg.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if data(cx.mob).is_none_or(|turtle| turtle.has_egg) {
            return false;
        }
        self.breed.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.breed.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.breed.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.breed.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.breed.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.breed.requires_update_every_tick()
    }
}

/// `TurtleLayEggGoal`: walks to a sand block near its home and digs the eggs in.
#[derive(Debug, Clone, PartialEq)]
pub struct LayEgg {
    /// The shared `MoveToBlockGoal` state.
    pub walk: MoveToBlock,
}

impl LayEgg {
    /// `new TurtleLayEggGoal(turtle, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            walk: MoveToBlock::new(speed, 16),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.walk.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "TurtleLayEggGoal"
    }

    /// `canUse`: has egg, home within 9, and a target.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(turtle) = data(cx.mob) else {
            return false;
        };
        turtle.has_egg
            && closer(turtle.home_pos, cx.mob.base().pos, 9.0)
            && self.walk.can_use(cx, valid_lay_egg)
    }

    /// `canContinueToUse`: the walk, has egg and home within 9.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(turtle) = data(cx.mob) else {
            return false;
        };
        turtle.has_egg
            && closer(turtle.home_pos, cx.mob.base().pos, 9.0)
            && self.walk.can_continue(cx, valid_lay_egg)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.walk.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: the walk, then the digging counter and the egg (Paper's
    /// `TurtleStartDiggingEvent`, `TurtleLayEggEvent` and `EntityChangeBlockEvent`).
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.walk.tick(cx, 40);
        let reached = self.walk.reached_target;
        let in_water = in_water(cx.mob);
        if in_water || !reached {
            return;
        }
        let lay_egg_counter = data(cx.mob).map_or(0, |turtle| turtle.lay_egg_counter);
        if lay_egg_counter < 1 {
            let event = TurtleStartDigging {
                entity: cx.mob.id,
                pos: self.walk.block_pos,
            };
            let decision = {
                let hooks = cx.mob.hooks();
                let scope = cx.mob.world.context_ref().hook_scope();
                hooks.ask(|hooks| hooks.turtle_start_digging(scope, &event))
            };
            if matches!(decision, Decision::Allow) {
                set(cx.mob, |turtle| turtle.set_laying_egg(true));
            }
        } else if lay_egg_counter > adjusted_tick_delay(true, 200) {
            let egg_pos = BlockPos::new(
                self.walk.block_pos.x,
                self.walk.block_pos.y + 1,
                self.walk.block_pos.z,
            );
            // The egg count is drawn before the events (Paper's order).
            let eggs = cx.mob.e().next_int(4) + 1;
            let event = TurtleLayEgg {
                entity: cx.mob.id,
                pos: egg_pos,
                egg_count: eggs,
            };
            let decision = {
                let hooks = cx.mob.hooks();
                let scope = cx.mob.world.context_ref().hook_scope();
                hooks.ask(|hooks| hooks.turtle_lay_egg(scope, &event))
            };
            let count = match decision {
                Decision::Allow => Some(eggs),
                Decision::Cancel => None,
                Decision::Modify(count) => Some(count),
            };
            let state = count.and_then(|count| {
                let state = plank_data::blocks::block("minecraft:turtle_egg")
                    .and_then(|block| block.state_with(&[("eggs", &count.to_string())]))?;
                change_allowed(cx, egg_pos, state).then_some(state)
            });
            if let Some(state) = state {
                // `TurtleLayEggGoal`: a blocks sound at the turtle's block position, its pitch
                // from the level random. 26.3 plays it for a silent turtle too; 26.4 skips
                // both the sound and the draw.
                if plank_data::game_data::current() != plank_data::GameVersion::V26_4
                    || !cx.mob.base().silent
                {
                    let pitch = 0.9 + cx.mob.l().next_float() * 0.2;
                    if let Some(sound) =
                        crate::entity::mob::sounds::sound_id("minecraft:entity.turtle.lay_egg")
                    {
                        let at = cx.mob.base().block_pos();
                        cx.mob.world.context().events.entities.push(
                            crate::entity::events::EntityEvent::Sound {
                                sound,
                                source: crate::world::events::SoundSource::Blocks,
                                pos: Vec3::new(
                                    f64::from(at.x) + 0.5,
                                    f64::from(at.y) + 0.5,
                                    f64::from(at.z) + 0.5,
                                ),
                                volume: 0.3,
                                pitch,
                                except: None,
                            },
                        );
                    }
                }
                cx.mob.world.set_block_default(
                    egg_pos,
                    state,
                    crate::world::flags::UpdateFlags::ALL,
                );
                let turtle = EntityRef::Stored(cx.mob.id);
                let context = GameEventContext::of_entity_and_state(turtle, state);
                cx.mob.world.post_game_event(
                    GameEvent::BLOCK_PLACE,
                    block_center(egg_pos),
                    &context,
                );
            }
            // The bookkeeping runs even when an event cancelled the placement.
            set(cx.mob, |turtle| {
                turtle.set_has_egg(false);
                turtle.set_laying_egg(false);
            });
            if let Some(ageable) = &mut cx.mob.mob_mut().mob.ageable {
                ageable.in_love = 600;
            }
        }
        if data(cx.mob).is_some_and(|turtle| turtle.laying_egg) {
            set(cx.mob, |turtle| turtle.lay_egg_counter += 1);
        }
    }

    /// `requiresUpdateEveryTick`: the `MoveToBlockGoal`'s true.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `TurtleLayEggGoal.isValidTarget`: air above and sand.
fn valid_lay_egg(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    crate::blocks::families::state::is_air(cx.mob.world.state(above))
        && crate::blocks::families::state::in_tag(cx.mob.world.state(pos), "minecraft:sand")
}

/// `TurtleGoToWaterGoal`: walks to water while dry.
#[derive(Debug, Clone, PartialEq)]
pub struct GoToWater {
    /// The shared `MoveToBlockGoal` state.
    pub walk: MoveToBlock,
    /// `speedModifier`.
    pub speed: f64,
}

impl Default for GoToWater {
    fn default() -> Self {
        let mut walk = MoveToBlock::new(1.0, 24);
        walk.vertical_search_start = -1;
        Self { walk, speed: 1.0 }
    }
}

impl GoToWater {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.walk.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "TurtleGoToWaterGoal"
    }

    /// `canUse`: a baby out of water, or an adult out of water not going home with no egg.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let baby = cx.mob.mob().is_baby();
        let in_water = in_water(cx.mob);
        if !baby || in_water {
            let Some(turtle) = data(cx.mob) else {
                return false;
            };
            if turtle.going_home || in_water || turtle.has_egg {
                return false;
            }
        }
        let speed = if baby { 2.0 } else { self.speed };
        self.walk.speed = speed;
        self.walk.can_use(cx, valid_water)
    }

    /// `canContinueToUse`: not in water, within the tries and the target valid.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !in_water(cx.mob) && self.walk.try_ticks <= 1200 && valid_water(cx, self.walk.block_pos)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.walk.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: the walk, recalculating the path every 160 ticks.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.walk.tick(cx, 160);
    }

    /// `requiresUpdateEveryTick`: the `MoveToBlockGoal`'s true.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `TurtleGoToWaterGoal.isValidTarget`: water.
fn valid_water(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
    is_water_block(cx.mob.world.as_dyn(), pos)
}

/// `TurtleGoHomeGoal`: walks back to its home.
#[derive(Debug, Clone, PartialEq)]
pub struct GoHome {
    /// `speedModifier`.
    pub speed: f64,
    /// `stuck`.
    pub stuck: bool,
    /// `closeToHomeTryTicks`.
    pub close_to_home_try_ticks: i32,
}

impl GoHome {
    /// `new TurtleGoHomeGoal(turtle, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            stuck: false,
            close_to_home_try_ticks: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        // `TurtleGoHomeGoal` overrides no flags.
        Flags::default()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "TurtleGoHomeGoal"
    }

    /// `canUse`: an adult with an egg, or one in every 700 draws that is far from home;
    /// Paper's `TurtleGoHomeEvent` can veto it.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if cx.mob.mob().is_baby() {
            return false;
        }
        let Some(turtle) = data(cx.mob) else {
            return false;
        };
        let can = if turtle.has_egg {
            true
        } else {
            let draw = cx.mob.e().next_int(reduced_tick_delay(700));
            draw == 0 && !closer(turtle.home_pos, cx.mob.base().pos, 64.0)
        };
        if !can {
            return false;
        }
        let event = TurtleGoHome { entity: cx.mob.id };
        let hooks = cx.mob.hooks();
        let scope = cx.mob.world.context_ref().hook_scope();
        !matches!(
            hooks.ask(|hooks| hooks.turtle_go_home(scope, &event)),
            Decision::Cancel
        )
    }

    /// `start`: going home, not stuck, no tries.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |turtle| turtle.going_home = true);
        self.stuck = false;
        self.close_to_home_try_ticks = 0;
    }

    /// `stop`: not going home.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |turtle| turtle.going_home = false);
    }

    /// `canContinueToUse`: home farther than 7, not stuck, within the tries.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(turtle) = data(cx.mob) else {
            return false;
        };
        !closer(turtle.home_pos, cx.mob.base().pos, 7.0)
            && !self.stuck
            && self.close_to_home_try_ticks <= adjusted_tick_delay(false, 600)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `tick`: searches toward home when the navigation is done.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(turtle) = data(cx.mob) else {
            return;
        };
        if closer(turtle.home_pos, cx.mob.base().pos, 16.0) {
            self.close_to_home_try_ticks += 1;
        }
        if !cx.nav.is_done() {
            return;
        }
        let home = bottom_center(turtle.home_pos);
        let close = closer(turtle.home_pos, cx.mob.base().pos, 16.0);
        let speed = self.speed;
        let mut next = random_pos::default_pos_towards(
            cx.mob,
            &*cx.nav,
            16,
            3,
            home,
            std::f64::consts::PI / 10.0,
        );
        if next.is_none() {
            next = random_pos::default_pos_towards(
                cx.mob,
                &*cx.nav,
                8,
                7,
                home,
                std::f64::consts::FRAC_PI_2,
            );
        }
        if let Some(pos) = next
            && !close
            && !is_water_block(cx.mob.world.as_dyn(), containing(pos))
        {
            next = random_pos::default_pos_towards(
                cx.mob,
                &*cx.nav,
                16,
                5,
                home,
                std::f64::consts::FRAC_PI_2,
            );
        }
        let Some(pos) = next else {
            self.stuck = true;
            return;
        };
        cx.nav.move_to_pos(cx.mob, pos.x, pos.y, pos.z, speed);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `TurtleTravelGoal`: swims toward a far away point.
#[derive(Debug, Clone, PartialEq)]
pub struct Travel {
    /// `speedModifier`.
    pub speed: f64,
    /// `stuck`.
    pub stuck: bool,
}

impl Travel {
    /// `new TurtleTravelGoal(turtle, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            stuck: false,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        // `TurtleTravelGoal` overrides no flags.
        Flags::default()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "TurtleTravelGoal"
    }

    /// `canUse`: not going home, no egg and in water.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(turtle) = data(cx.mob) else {
            return false;
        };
        !turtle.going_home && !turtle.has_egg && in_water(cx.mob)
    }

    /// `start`: draws the target offset and stores the travel position.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let sea_level = cx.mob.environment().sea_level;
        let swimmer_pos = cx.mob.base().pos;
        // Draw order matters: across, then up, then along, each centred on zero.
        let across_offset = cx.mob.e().next_int(1025) - 512;
        let drawn_vertical = cx.mob.e().next_int(9) - 4;
        let along_offset = cx.mob.e().next_int(1025) - 512;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's int cast of a coordinate"
        )]
        let feet_block_y = swimmer_pos.y as i32;
        // Above the surface the swimmer stays at its own level instead.
        let vertical_offset = match (drawn_vertical + feet_block_y).cmp(&(sea_level - 1)) {
            std::cmp::Ordering::Greater => 0,
            _ => drawn_vertical,
        };
        let far_target = containing(Vec3::new(
            swimmer_pos.x + f64::from(across_offset),
            swimmer_pos.y + f64::from(vertical_offset),
            swimmer_pos.z + f64::from(along_offset),
        ));
        set(cx.mob, |turtle| turtle.travel_pos = Some(far_target));
        self.stuck = false;
    }

    /// `tick`: searches toward the travel position when the navigation is done.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(turtle) = data(cx.mob) else {
            return;
        };
        let Some(travel) = turtle.travel_pos else {
            self.stuck = true;
            return;
        };
        if !cx.nav.is_done() {
            return;
        }
        let target = bottom_center(travel);
        let speed = self.speed;
        let mut next = random_pos::default_pos_towards(
            cx.mob,
            &*cx.nav,
            16,
            3,
            target,
            std::f64::consts::PI / 10.0,
        );
        if next.is_none() {
            next = random_pos::default_pos_towards(
                cx.mob,
                &*cx.nav,
                8,
                7,
                target,
                std::f64::consts::FRAC_PI_2,
            );
        }
        if let Some(pos) = next {
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
            let x = pos.x.floor() as i32;
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
            let z = pos.z.floor() as i32;
            let loaded = [(-34, -34), (-34, 34), (34, -34), (34, 34)]
                .iter()
                .all(|(dx, dz)| cx.mob.world.is_loaded(BlockPos::new(x + dx, 0, z + dz)));
            if !loaded {
                next = None;
            }
        }
        let Some(pos) = next else {
            self.stuck = true;
            return;
        };
        cx.nav.move_to_pos(cx.mob, pos.x, pos.y, pos.z, speed);
    }

    /// `canContinueToUse`: navigating, not stuck, not going home, not in love and no egg.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(turtle) = data(cx.mob) else {
            return false;
        };
        !cx.nav.is_done()
            && !self.stuck
            && !turtle.going_home
            && !crate::entity::mob::breeding::is_in_love(cx.mob.mob())
            && !turtle.has_egg
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `stop`: clears the travel position.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |turtle| turtle.travel_pos = None);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `TurtleRandomStrollGoal`: the stroll gated on land, not going home and no egg.
#[derive(Debug, Clone, PartialEq)]
pub struct RandomStroll {
    /// The shared stroll goal.
    pub stroll: RandomStrollGoal,
}

impl Default for RandomStroll {
    fn default() -> Self {
        // `new TurtleRandomStrollGoal(this, 1.0, 100)`: the turtle's interval is 100.
        let mut stroll = RandomStrollGoal::new(1.0);
        stroll.interval = 100;
        Self { stroll }
    }
}

impl RandomStroll {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.stroll.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "TurtleRandomStrollGoal"
    }

    /// `canUse`: the gate, then the stroll.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(turtle) = data(cx.mob) else {
            return false;
        };
        if in_water(cx.mob) || turtle.going_home || turtle.has_egg {
            return false;
        }
        self.stroll.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.stroll.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.stroll.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.stroll.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.stroll.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.stroll.requires_update_every_tick()
    }
}

/// Paper's `callEntityChangeBlockEvent(turtle, pos, to)`: whether the egg placement happens.
fn change_allowed(cx: &mut AiCx<'_, '_>, pos: BlockPos, to: u16) -> bool {
    let event = EntityChangeBlock {
        entity: cx.mob.id,
        pos,
        to,
        cancelled: false,
    };
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    match hooks.ask(|hooks| hooks.entity_change_block(scope, &event)) {
        Decision::Allow => true,
        Decision::Cancel => false,
        Decision::Modify(allowed) => allowed,
    }
}
