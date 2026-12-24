//! The rabbit's own goals (M11d RB): the climb on powder snow, the panic that keeps the
//! hop speed, the avoid goal the killer bunny skips, and the carrot garden raid.

use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::control::DEFAULT_MAX_HEAD_X_ROT;
use crate::entity::ai::goal::animal::PanicGoal;
use crate::entity::ai::goal::movement::AvoidEntityGoal;
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::ai::goal::{Flags, JUMP, MOVE, reduced_tick_delay};
use crate::entity::mob::kinds::rabbit::RabbitVariant;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The rabbit's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum RabbitGoal {
    /// `ClimbOnTopOfPowderSnowGoal`.
    ClimbPowderSnow(ClimbPowderSnowGoal),
    /// `Rabbit.RabbitPanicGoal`.
    Panic(RabbitPanicGoal),
    /// `Rabbit.RabbitAvoidEntityGoal`.
    Avoid(RabbitAvoidEntityGoal),
    /// `Rabbit.RaidGardenGoal`.
    RaidGarden(RaidGardenGoal),
}

impl RabbitGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::ClimbPowderSnow(goal) => goal.flags(),
            Self::Panic(goal) => goal.flags(),
            Self::Avoid(goal) => goal.flags(),
            Self::RaidGarden(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::ClimbPowderSnow(goal) => goal.java_name(),
            Self::Panic(goal) => goal.java_name(),
            Self::Avoid(goal) => goal.java_name(),
            Self::RaidGarden(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::ClimbPowderSnow(goal) => goal.can_use(cx),
            Self::Panic(goal) => goal.can_use(cx),
            Self::Avoid(goal) => goal.can_use(cx),
            Self::RaidGarden(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::ClimbPowderSnow(goal) => goal.can_continue(cx),
            Self::Panic(goal) => goal.can_continue(cx),
            Self::Avoid(goal) => goal.can_continue(cx),
            Self::RaidGarden(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::ClimbPowderSnow(goal) => goal.is_interruptable(),
            Self::Panic(goal) => goal.is_interruptable(),
            Self::Avoid(goal) => goal.is_interruptable(),
            Self::RaidGarden(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::ClimbPowderSnow(goal) => goal.start(cx),
            Self::Panic(goal) => goal.start(cx),
            Self::Avoid(goal) => goal.start(cx),
            Self::RaidGarden(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::ClimbPowderSnow(goal) => goal.stop(cx),
            Self::Panic(goal) => goal.stop(cx),
            Self::Avoid(goal) => goal.stop(cx),
            Self::RaidGarden(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::ClimbPowderSnow(goal) => goal.tick(cx),
            Self::Panic(goal) => goal.tick(cx),
            Self::Avoid(goal) => goal.tick(cx),
            Self::RaidGarden(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::ClimbPowderSnow(goal) => goal.requires_update_every_tick(),
            Self::Panic(goal) => goal.requires_update_every_tick(),
            Self::Avoid(goal) => goal.requires_update_every_tick(),
            Self::RaidGarden(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `ClimbOnTopOfPowderSnowGoal`: in powder snow, a powder-snow-walkable mob jumps to climb
/// out. Shares the silverfish's `canUse` body (the same goal).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClimbPowderSnowGoal;

impl ClimbPowderSnowGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        JUMP
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "ClimbOnTopOfPowderSnowGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        crate::entity::mob::kinds::silverfish::climb_can_use(cx)
    }

    /// `canContinueToUse`: the goal's default, its `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: nothing.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: requests a jump.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.jump.jump();
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `Rabbit.RabbitPanicGoal`: the panic goal, then the rabbit's speed modifier set to the
/// panic speed every tick.
#[derive(Debug, Clone, PartialEq)]
pub struct RabbitPanicGoal {
    /// The inner panic.
    pub inner: PanicGoal,
}

impl RabbitPanicGoal {
    /// `new RabbitPanicGoal(rabbit, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            inner: PanicGoal::new(speed),
        }
    }

    /// The panic speed.
    pub fn speed(&self) -> f64 {
        self.inner.speed
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RabbitPanicGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`: the panic's, then the hop speed.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
        let speed = self.speed();
        super::set_speed_modifier(cx, speed);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Rabbit.RabbitAvoidEntityGoal`: the shared avoid goal, skipped by the killer bunny.
#[derive(Debug, Clone, PartialEq)]
pub struct RabbitAvoidEntityGoal {
    /// The inner avoid.
    pub inner: AvoidEntityGoal,
}

impl RabbitAvoidEntityGoal {
    /// `new RabbitAvoidEntityGoal(rabbit, class, maxDist, walk, sprint)`.
    pub fn new(class: EntityClass, max_dist: f32, walk_speed: f64, sprint_speed: f64) -> Self {
        Self {
            inner: AvoidEntityGoal::new(class, max_dist, walk_speed, sprint_speed),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RabbitAvoidEntityGoal"
    }

    /// `canUse`: never for the killer bunny.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let evil = matches!(&cx.mob.mob().species, crate::entity::mob::species::Species::Rabbit(data) if data.variant == RabbitVariant::Evil);
        !evil && self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `Rabbit.RaidGardenGoal`: a `MoveToBlockGoal` (0.7 speed, 16 range) that eats a grown
/// carrot, under the mob griefing rule and while the rabbit wants more food.
#[derive(Debug, Clone, PartialEq)]
pub struct RaidGardenGoal {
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
    /// `wantsToRaid`.
    pub wants_to_raid: bool,
    /// `canRaid`.
    pub can_raid: bool,
}

impl RaidGardenGoal {
    /// `new RaidGardenGoal(rabbit)`.
    pub fn new() -> Self {
        Self {
            speed: 0.7,
            search_range: 16,
            vertical_search_range: 1,
            vertical_search_start: 0,
            next_start_tick: 0,
            try_ticks: 0,
            max_stay_ticks: 0,
            block_pos: BlockPos::new(0, 0, 0),
            reached_target: false,
            wants_to_raid: false,
            can_raid: false,
        }
    }

    /// The goal's flags (`MoveToBlockGoal`).
    pub fn flags(&self) -> Flags {
        MOVE | JUMP
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RaidGardenGoal"
    }

    /// `isValidTarget`: a supports-crops block with a fully grown carrot above, while the
    /// rabbit wants food and is not already raiding.
    fn is_valid_target(&mut self, cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
        use crate::blocks::families::state;

        let block = cx.mob.world.state(pos);
        if state::in_static_tag(block, "minecraft:supports_crops")
            && self.wants_to_raid
            && !self.can_raid
        {
            let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
            let above_state = cx.mob.world.state(above);
            if state::name(above_state) == "minecraft:carrots"
                && state::get(above_state, "age") == Some("7")
            {
                self.can_raid = true;
                return true;
            }
        }
        false
    }

    /// `findNearestBlock`: the rings and layers in vanilla's order, the first valid target
    /// inside the home.
    fn find_nearest_block(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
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
                            && self.is_valid_target(cx, pos)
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

    /// `canUse`: the griefing and food gate first, then the restart timer and the search.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.next_start_tick <= 0 {
            if !cx.mob.rules().mob_griefing {
                return false;
            }
            self.can_raid = false;
            self.wants_to_raid = matches!(&cx.mob.mob().species, crate::entity::mob::species::Species::Rabbit(data) if data.wants_more_food());
        }
        if self.next_start_tick > 0 {
            self.next_start_tick -= 1;
            return false;
        }
        self.next_start_tick = reduced_tick_delay(200 + cx.mob.e().next_int(200));
        self.find_nearest_block(cx)
    }

    /// `canContinueToUse`: a raid in progress within the try and stay limits, the block
    /// still valid.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_raid
            && self.try_ticks >= -self.max_stay_ticks
            && self.try_ticks <= 1200
            && self.is_valid_target(cx, self.block_pos)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: walks to the block and rolls the stay cap.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let BlockPos { x, y, z } = self.block_pos;
        // The rabbit heads for the middle of the cell on top of the block.
        let (east, up, south) = (f64::from(x) + 0.5, f64::from(y) + 1.0, f64::from(z) + 0.5);
        cx.nav.move_to_pos(cx.mob, east, up, south, self.speed);
        self.try_ticks = 0;
        self.max_stay_ticks = crate::entity::ai::goal::block::stay_ticks(cx.mob.e());
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: the walk, the look at the crop, and the eating at the target.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.walk(cx);
        let block = self.block_pos;
        cx.look.set_look_at(
            f64::from(block.x) + 0.5,
            f64::from(block.y) + 1.0,
            f64::from(block.z) + 0.5,
            10.0,
            DEFAULT_MAX_HEAD_X_ROT,
        );
        if !self.reached_target {
            return;
        }
        let crops = BlockPos::new(block.x, block.y + 1, block.z);
        let state = cx.mob.world.state(crops);
        if self.can_raid && crate::blocks::families::state::name(state) == "minecraft:carrots" {
            let age = crate::blocks::families::state::get(state, "age")
                .and_then(|age| age.parse::<i32>().ok())
                .unwrap_or(0);
            if age == 0 {
                let air = plank_data::blocks::default_state("minecraft:air").unwrap_or(0);
                cx.mob
                    .set_block(crops, air, crate::world::flags::UpdateFlags::CLIENTS);
                crate::world::destroy_block(
                    cx.mob.world,
                    crops,
                    true,
                    Some(cx.mob.id),
                    crate::world::flags::UPDATE_LIMIT,
                );
            } else {
                let next = carrot_at(age - 1);
                cx.mob
                    .set_block(crops, next, crate::world::flags::UpdateFlags::CLIENTS);
                let context = GameEventContext::of(EntityRef::Stored(cx.mob.id));
                cx.mob.world.post_game_event(
                    GameEvent::BLOCK_CHANGE,
                    block_center(crops),
                    &context,
                );
                let silent = cx.mob.base().silent;
                crate::world::destroy_particles_event(cx.mob.world, silent, crops, state);
            }
            if let crate::entity::mob::species::Species::Rabbit(data) =
                &mut cx.mob.mob_mut().species
            {
                data.more_carrot_ticks = super::MORE_CARROTS_DELAY;
            }
        }
        self.can_raid = false;
        self.next_start_tick = 10;
    }

    /// `MoveToBlockGoal.tick`: the walk to the block above the target, repathing every 40
    /// try ticks, and reaching within one block of its center.
    fn walk(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = BlockPos::new(self.block_pos.x, self.block_pos.y + 1, self.block_pos.z);
        let pos = cx.mob.base().pos;
        let center = Vec3::new(
            f64::from(target.x) + 0.5,
            f64::from(target.y) + 0.5,
            f64::from(target.z) + 0.5,
        );
        if center.distance_squared(pos) >= 1.0 {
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
        } else {
            self.reached_target = true;
            self.try_ticks -= 1;
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

impl Default for RaidGardenGoal {
    fn default() -> Self {
        Self::new()
    }
}

/// The carrot block state at `age`.
fn carrot_at(age: i32) -> u16 {
    let age = age.to_string();
    plank_data::blocks::block("minecraft:carrots")
        .and_then(|block| block.state_with(&[("age", age.as_str())]))
        .unwrap_or(0)
}
