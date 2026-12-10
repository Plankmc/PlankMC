//! The feline goals (M11d CT): the cat's and ocelot's own goals of the goal library.
//!
//! Ported here: `SitWhenOrderedToGoal`, `FollowOwnerGoal`, `CatLieOnBlockGoal` and
//! `CatSitOnBlockGoal` (both `MoveToBlockGoal`s), `CatTemptGoal` / `OcelotTemptGoal`, the
//! avoid-players goal gated on the tame/trust flag, `OcelotAttackGoal` and
//! `CatRelaxOnOwnerGoal` (with the morning gift).
//!
//! Not here yet (known differences): the non-tame random target goals (the target library
//! has no tame gate) and the cat's scare of creepers (the creeper's own avoid goals already
//! cover it).

use plank_types::BlockPos;

use super::{Flags, JUMP, MOVE, reduced_tick_delay};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::goal::animal::TemptGoal;
use crate::entity::ai::goal::movement::AvoidEntityGoal;
use crate::entity::mob::kinds::{cat, ocelot};
use crate::loot::random::RandomSource;

/// The squared distance between two points.
fn dist_sqr(a: plank_types::Vec3, b: plank_types::Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

/// One feline goal.
#[derive(Debug, Clone, PartialEq)]
pub enum FelineGoal {
    /// `SitWhenOrderedToGoal`.
    SitWhenOrdered(SitWhenOrdered),
    /// `FollowOwnerGoal`.
    FollowOwner(FollowOwner),
    /// `CatLieOnBlockGoal` or `CatSitOnBlockGoal`.
    MoveToBlock(MoveToBlock),
    /// `CatTemptGoal` or `OcelotTemptGoal`.
    Tempt(Tempt),
    /// `CatAvoidEntityGoal` or `OcelotAvoidEntityGoal`.
    AvoidPlayers(AvoidPlayers),
    /// `OcelotAttackGoal`.
    OcelotAttack(OcelotAttack),
    /// `CatRelaxOnOwnerGoal`.
    RelaxOnOwner(RelaxOnOwner),
}

impl FelineGoal {
    /// Every goal of the enum, in declaration order (the seam tests).
    pub fn all() -> Vec<Self> {
        vec![
            Self::SitWhenOrdered(SitWhenOrdered),
            Self::FollowOwner(FollowOwner::new(1.0, 10.0, 5.0)),
            Self::MoveToBlock(MoveToBlock::lie()),
            Self::MoveToBlock(MoveToBlock::sit()),
            Self::Tempt(Tempt::cat(0.6)),
            Self::AvoidPlayers(AvoidPlayers::cat()),
            Self::OcelotAttack(OcelotAttack::default()),
            Self::RelaxOnOwner(RelaxOnOwner::default()),
        ]
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::SitWhenOrdered(goal) => goal.flags(),
            Self::FollowOwner(goal) => goal.flags(),
            Self::MoveToBlock(goal) => goal.flags(),
            Self::Tempt(goal) => goal.flags(),
            Self::AvoidPlayers(goal) => goal.flags(),
            Self::OcelotAttack(goal) => goal.flags(),
            Self::RelaxOnOwner(goal) => goal.flags(),
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::SitWhenOrdered(goal) => goal.java_name(),
            Self::FollowOwner(goal) => goal.java_name(),
            Self::MoveToBlock(goal) => goal.java_name(),
            Self::Tempt(goal) => goal.java_name(),
            Self::AvoidPlayers(goal) => goal.java_name(),
            Self::OcelotAttack(goal) => goal.java_name(),
            Self::RelaxOnOwner(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::SitWhenOrdered(goal) => goal.can_use(cx),
            Self::FollowOwner(goal) => goal.can_use(cx),
            Self::MoveToBlock(goal) => goal.can_use(cx),
            Self::Tempt(goal) => goal.can_use(cx),
            Self::AvoidPlayers(goal) => goal.can_use(cx),
            Self::OcelotAttack(goal) => goal.can_use(cx),
            Self::RelaxOnOwner(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::SitWhenOrdered(goal) => goal.can_continue(cx),
            Self::FollowOwner(goal) => goal.can_continue(cx),
            Self::MoveToBlock(goal) => goal.can_continue(cx),
            Self::Tempt(goal) => goal.can_continue(cx),
            Self::AvoidPlayers(goal) => goal.can_continue(cx),
            Self::OcelotAttack(goal) => goal.can_continue(cx),
            Self::RelaxOnOwner(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::SitWhenOrdered(goal) => goal.start(cx),
            Self::FollowOwner(goal) => goal.start(cx),
            Self::MoveToBlock(goal) => goal.start(cx),
            Self::Tempt(goal) => goal.start(cx),
            Self::AvoidPlayers(goal) => goal.start(cx),
            Self::OcelotAttack(goal) => goal.start(cx),
            Self::RelaxOnOwner(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::SitWhenOrdered(goal) => goal.stop(cx),
            Self::FollowOwner(goal) => goal.stop(cx),
            Self::MoveToBlock(goal) => goal.stop(cx),
            Self::Tempt(goal) => goal.stop(cx),
            Self::AvoidPlayers(goal) => goal.stop(cx),
            Self::OcelotAttack(goal) => goal.stop(cx),
            Self::RelaxOnOwner(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::SitWhenOrdered(goal) => goal.tick(cx),
            Self::FollowOwner(goal) => goal.tick(cx),
            Self::MoveToBlock(goal) => goal.tick(cx),
            Self::Tempt(goal) => goal.tick(cx),
            Self::AvoidPlayers(goal) => goal.tick(cx),
            Self::OcelotAttack(goal) => goal.tick(cx),
            Self::RelaxOnOwner(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::MoveToBlock(_) | Self::OcelotAttack(_))
    }
}

/// `registerGoals` of `Cat`.
pub fn register_cat_goals(ai: &mut crate::entity::ai::MobAi, _type_id: i32) {
    use super::GoalKind;
    use super::animal::{BreedGoal, PanicGoal};
    use super::look::LookAtPlayerGoal;
    use super::movement::{FloatGoal, RandomStrollGoal};
    use super::target::EntityClass;

    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(1, GoalKind::Panic(PanicGoal::new(1.5)));
    goals.add(
        2,
        GoalKind::Feline(FelineGoal::SitWhenOrdered(SitWhenOrdered)),
    );
    goals.add(
        3,
        GoalKind::Feline(FelineGoal::RelaxOnOwner(RelaxOnOwner::default())),
    );
    goals.add(4, GoalKind::Feline(FelineGoal::Tempt(Tempt::cat(0.6))));
    goals.add(
        5,
        GoalKind::Feline(FelineGoal::MoveToBlock(MoveToBlock::lie())),
    );
    goals.add(
        6,
        GoalKind::Feline(FelineGoal::FollowOwner(FollowOwner::new(1.0, 10.0, 5.0))),
    );
    goals.add(
        7,
        GoalKind::Feline(FelineGoal::MoveToBlock(MoveToBlock::sit())),
    );
    goals.add(
        8,
        GoalKind::LeapAtTarget(super::combat::LeapAtTargetGoal::new(0.3)),
    );
    goals.add(
        9,
        GoalKind::Feline(FelineGoal::OcelotAttack(OcelotAttack::default())),
    );
    goals.add(10, GoalKind::Breed(BreedGoal::new(0.8)));
    goals.add(
        11,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.8)),
    );
    goals.add(
        12,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 10.0)),
    );
    // `reassessTameGoals` adds the avoid goal after the goals above (priority 4).
    goals.add(
        4,
        GoalKind::Feline(FelineGoal::AvoidPlayers(AvoidPlayers::cat())),
    );
}

/// `registerGoals` of `Ocelot`.
pub fn register_ocelot_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    use super::GoalKind;
    use super::animal::BreedGoal;
    use super::look::LookAtPlayerGoal;
    use super::movement::{FloatGoal, RandomStrollGoal};
    use super::target::EntityClass;

    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(3, GoalKind::Tempt(TemptGoal::new(0.6, type_id, true)));
    goals.add(
        7,
        GoalKind::LeapAtTarget(super::combat::LeapAtTargetGoal::new(0.3)),
    );
    goals.add(
        8,
        GoalKind::Feline(FelineGoal::OcelotAttack(OcelotAttack::default())),
    );
    goals.add(9, GoalKind::Breed(BreedGoal::new(0.8)));
    goals.add(
        10,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.8)),
    );
    goals.add(
        11,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 10.0)),
    );
    goals.add(
        4,
        GoalKind::Feline(FelineGoal::AvoidPlayers(AvoidPlayers::ocelot())),
    );
}

/// `SitWhenOrderedToGoal`: an ordered cat sits, unless in water or airborne.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SitWhenOrdered;

impl SitWhenOrdered {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | JUMP
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "SitWhenOrderedToGoal"
    }

    /// `canUse`: an ordered or tamed cat, not in water, on the ground, and (a loaded owner
    /// hurt nearby would veto; that fact is not in the player port yet) ordered.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let (ordered, tame) = match cat::data(&cx.mob.mob().species) {
            Some(data) => (data.tame.sitting, data.tame.tame),
            None => return false,
        };
        if !ordered && !tame {
            return false;
        }
        if cx.mob.base().physics.in_water {
            return false;
        }
        if !cx.mob.base().on_ground {
            return false;
        }
        ordered
    }

    /// `canContinueToUse`: still ordered.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        cat::data(&cx.mob.mob().species).is_some_and(|data| data.tame.sitting)
    }

    /// `start`: stops the path and sits.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
        cat::set_in_sitting_pose(cx.mob, true);
    }

    /// `stop`: stands.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cat::set_in_sitting_pose(cx.mob, false);
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = cx;
    }
}

/// `FollowOwnerGoal`: follows a loaded owner, teleporting when too far.
#[derive(Debug, Clone, PartialEq)]
pub struct FollowOwner {
    /// `speedModifier`.
    pub speed: f64,
    /// `startDistance`.
    pub start_distance: f32,
    /// `stopDistance`.
    pub stop_distance: f32,
    /// `owner`.
    pub owner: Option<EntityRef>,
    /// `timeToRecalcPath`.
    pub time_to_recalc: i32,
}

impl FollowOwner {
    /// `new FollowOwnerGoal(tamable, speed, start, stop)`.
    pub fn new(speed: f64, start: f32, stop: f32) -> Self {
        Self {
            speed,
            start_distance: start,
            stop_distance: stop,
            owner: None,
            time_to_recalc: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | super::LOOK
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FollowOwnerGoal"
    }

    /// `canUse`: a loaded owner, able to move to it, farther than the start distance.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = cat::data(&cx.mob.mob().species) else {
            return false;
        };
        let Some(owner) = data.tame.owner_entity(cx.mob) else {
            return false;
        };
        if data.tame.unable_to_move_to_owner(cx.mob) {
            return false;
        }
        let Some(facts) = cx.mob.living(owner) else {
            return false;
        };
        if dist_sqr(cx.mob.base().pos, facts.pos)
            < f64::from(self.start_distance) * f64::from(self.start_distance)
        {
            return false;
        }
        self.owner = Some(owner);
        true
    }

    /// `canContinueToUse`: the path is not done, still able to move and farther than the
    /// stop distance.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if cx.nav.is_done() {
            return false;
        }
        let Some(owner) = self.owner else {
            return false;
        };
        let Some(data) = cat::data(&cx.mob.mob().species) else {
            return false;
        };
        if data.tame.unable_to_move_to_owner(cx.mob) {
            return false;
        }
        let Some(facts) = cx.mob.living(owner) else {
            return false;
        };
        dist_sqr(cx.mob.base().pos, facts.pos)
            > f64::from(self.stop_distance) * f64::from(self.stop_distance)
    }

    /// `start`: the recalc timer.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = cx;
        self.time_to_recalc = 0;
    }

    /// `stop`: forgets the owner and stops the path.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.owner = None;
        cx.nav.stop();
    }

    /// `tick`: looks at the owner, and every ten ticks (adjusted) teleports when too far or
    /// walks to it.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(owner) = self.owner else {
            return;
        };
        let data = cat::data(&cx.mob.mob().species).cloned();
        let far = data
            .as_ref()
            .is_some_and(|data| data.tame.should_try_teleport_to_owner(cx.mob));
        if !far {
            let head = crate::entity::mob::kinds::max_head_yaw(cx.mob.mob());
            cx.look.set_look_at_entity(cx.mob, owner, head, 40.0);
        }
        self.time_to_recalc -= 1;
        if self.time_to_recalc > 0 {
            return;
        }
        self.time_to_recalc = reduced_tick_delay(10);
        if far {
            if let Some(data) = data {
                data.tame.teleport_to_owner(cx.mob);
            }
        } else {
            cx.nav.move_to_entity(cx.mob, owner, self.speed);
        }
    }
}

/// Which `MoveToBlockGoal` this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveToBlockKind {
    /// `CatLieOnBlockGoal`.
    Lie,
    /// `CatSitOnBlockGoal`.
    Sit,
}

/// `CatLieOnBlockGoal` / `CatSitOnBlockGoal` (`MoveToBlockGoal`'s search, walk and stay).
#[derive(Debug, Clone, PartialEq)]
pub struct MoveToBlock {
    /// Which goal.
    pub kind: MoveToBlockKind,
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
    /// `new CatLieOnBlockGoal(cat, 1.1, 8)`.
    pub fn lie() -> Self {
        Self {
            kind: MoveToBlockKind::Lie,
            speed: 1.1,
            search_range: 8,
            vertical_search_range: 6,
            vertical_search_start: -2,
            next_start_tick: 0,
            try_ticks: 0,
            max_stay_ticks: 0,
            block_pos: BlockPos::new(0, 0, 0),
            reached_target: false,
        }
    }

    /// `new CatSitOnBlockGoal(cat, 0.8)`.
    pub fn sit() -> Self {
        Self {
            kind: MoveToBlockKind::Sit,
            speed: 0.8,
            search_range: 8,
            vertical_search_range: 1,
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

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self.kind {
            MoveToBlockKind::Lie => "CatLieOnBlockGoal",
            MoveToBlockKind::Sit => "CatSitOnBlockGoal",
        }
    }

    /// `isValidTarget`.
    fn is_valid_target(&self, cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
        use crate::blocks::families::state;

        let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
        if !state::is_air(cx.mob.world.state(above)) {
            return false;
        }
        let block = cx.mob.world.state(pos);
        match self.kind {
            MoveToBlockKind::Lie => state::in_static_tag(block, "minecraft:cats_can_lie_on"),
            MoveToBlockKind::Sit => {
                if !state::in_static_tag(block, "minecraft:cats_can_sit_on") {
                    return false;
                }
                let name = state::name(block);
                if name == "minecraft:chest" {
                    // The open count of a chest is not in the game crate: a chest is
                    // treated as closed (known difference while a player has it open).
                    true
                } else if name == "minecraft:furnace" {
                    state::get_bool(block, "lit")
                } else if state::in_static_tag(block, "minecraft:beds") {
                    state::get(block, "part") != Some("head")
                } else {
                    true
                }
            }
        }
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
                        if super::target::within_home(cx.mob, pos) && self.is_valid_target(cx, pos)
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

    /// `canUse`: the kind gate, then the restart timer and the search.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let (tame, sitting, lying) = match cat::data(&cx.mob.mob().species) {
            Some(data) => (data.tame.tame, data.tame.sitting, data.lying),
            None => return false,
        };
        if !tame || sitting {
            return false;
        }
        if self.kind == MoveToBlockKind::Lie && lying {
            return false;
        }
        if self.next_start_tick > 0 {
            self.next_start_tick -= 1;
            return false;
        }
        self.next_start_tick = match self.kind {
            MoveToBlockKind::Lie => 40,
            MoveToBlockKind::Sit => reduced_tick_delay(200 + cx.mob.e().next_int(200)),
        };
        self.find_nearest_block(cx)
    }

    /// `canContinueToUse`: within the try and stay limits, the block still valid.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.try_ticks >= -self.max_stay_ticks
            && self.try_ticks <= 1200
            && self.is_valid_target(cx, self.block_pos)
    }

    /// `start`: walks to the block and rolls the stay cap.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let block = self.block_pos;
        cx.nav.move_to_pos(
            cx.mob,
            f64::from(block.x) + 0.5,
            f64::from(block.y) + 1.0,
            f64::from(block.z) + 0.5,
            self.speed,
        );
        self.try_ticks = 0;
        let inner = cx.mob.e().next_int(1200);
        self.max_stay_ticks = cx.mob.e().next_int(inner + 1200) + 1200;
        cat::set_in_sitting_pose(cx.mob, false);
    }

    /// `stop`: leaves the pose.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self.kind {
            MoveToBlockKind::Lie => cat::set_lying(cx.mob, false),
            MoveToBlockKind::Sit => cat::set_in_sitting_pose(cx.mob, false),
        }
    }

    /// `tick`: the walk, then the pose of reaching (sit) or lying on the block.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = BlockPos::new(self.block_pos.x, self.block_pos.y + 1, self.block_pos.z);
        let center = plank_types::Vec3::new(
            f64::from(target.x) + 0.5,
            f64::from(target.y) + 0.5,
            f64::from(target.z) + 0.5,
        );
        if dist_sqr(cx.mob.base().pos, center) >= 1.0 {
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
        match self.kind {
            MoveToBlockKind::Lie => {
                cat::set_in_sitting_pose(cx.mob, false);
                if self.reached_target {
                    let lying = cat::data(&cx.mob.mob().species).is_some_and(|data| data.lying);
                    if !lying {
                        cat::set_lying(cx.mob, true);
                    }
                } else {
                    cat::set_lying(cx.mob, false);
                }
            }
            MoveToBlockKind::Sit => cat::set_in_sitting_pose(cx.mob, self.reached_target),
        }
    }
}

/// Which feline the tempt goal belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemptGate {
    /// `CatTemptGoal`: only an untamed cat.
    Cat,
    /// `OcelotTemptGoal`: canScare only while the ocelot is not trusting.
    Ocelot,
}

/// `CatTemptGoal` / `OcelotTemptGoal`: the tempt goal with its kind gate and the selected
/// player.
#[derive(Debug, Clone, PartialEq)]
pub struct Tempt {
    /// The wrapped `TemptGoal`.
    pub tempt: TemptGoal,
    /// The kind.
    pub gate: TemptGate,
    /// `selectedPlayer`.
    pub selected_player: Option<EntityRef>,
}

impl Tempt {
    /// `new CatTemptGoal(cat, 0.6, #cat_food, true)`.
    pub fn cat(speed: f64) -> Self {
        let type_id = crate::entity::types::type_id("minecraft:cat").unwrap_or(0);
        Self {
            tempt: TemptGoal::new(speed, type_id, true),
            gate: TemptGate::Cat,
            selected_player: None,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.tempt.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self.gate {
            TemptGate::Cat => "CatTemptGoal",
            TemptGate::Ocelot => "OcelotTemptGoal",
        }
    }

    /// Whether the kind gate allows the goal.
    fn gate_open(&self, cx: &AiCx<'_, '_>) -> bool {
        match self.gate {
            TemptGate::Cat => cat::data(&cx.mob.mob().species).is_some_and(|data| !data.tame.tame),
            TemptGate::Ocelot => {
                ocelot::data(&cx.mob.mob().species).is_some_and(|data| !data.trusting)
            }
        }
    }

    /// `canUse`: the gate, then the tempt goal.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.gate_open(cx) && self.tempt.can_use(cx)
    }

    /// `canContinueToUse`: the kind gate, then the tempt goal with `canScare` off for the
    /// selected player.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let scare = self.tempt.can_scare;
        self.tempt.can_scare = scare
            && self
                .selected_player
                .is_none_or(|selected| Some(selected) != self.tempt.player);
        let keep = self.gate_open(cx) && self.tempt.can_continue(cx);
        self.tempt.can_scare = scare;
        keep
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.tempt.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.tempt.stop(cx);
    }

    /// `tick`: the tempt goal, then the selected player by two chance draws.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.tempt.tick(cx);
        if self.selected_player.is_none() && cx.mob.e().next_int(reduced_tick_delay(600)) == 0 {
            self.selected_player = self.tempt.player;
        } else if cx.mob.e().next_int(reduced_tick_delay(500)) == 0 {
            self.selected_player = None;
        }
    }
}

/// Which kind the avoid goal belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvoidGate {
    /// `CatAvoidEntityGoal`: only an untamed cat.
    Cat,
    /// `OcelotAvoidEntityGoal`: only an untrusted ocelot.
    Ocelot,
}

/// `CatAvoidEntityGoal` / `OcelotAvoidEntityGoal`: the avoid-player goal gated on the flag.
#[derive(Debug, Clone, PartialEq)]
pub struct AvoidPlayers {
    /// The wrapped goal.
    pub avoid: AvoidEntityGoal,
    /// The kind.
    pub gate: AvoidGate,
}

impl AvoidPlayers {
    /// The untamed cat's goal (16 blocks, 0.8 walk, 1.33 sprint).
    pub fn cat() -> Self {
        Self {
            avoid: AvoidEntityGoal::new(super::target::EntityClass::Player, 16.0, 0.8, 1.33),
            gate: AvoidGate::Cat,
        }
    }

    /// The untrusted ocelot's goal.
    pub fn ocelot() -> Self {
        Self {
            avoid: AvoidEntityGoal::new(super::target::EntityClass::Player, 16.0, 0.8, 1.33),
            gate: AvoidGate::Ocelot,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.avoid.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self.gate {
            AvoidGate::Cat => "CatAvoidEntityGoal",
            AvoidGate::Ocelot => "OcelotAvoidEntityGoal",
        }
    }

    /// Whether the flag still allows avoiding.
    fn gate_open(&self, cx: &AiCx<'_, '_>) -> bool {
        match self.gate {
            AvoidGate::Cat => cat::data(&cx.mob.mob().species).is_some_and(|data| !data.tame.tame),
            AvoidGate::Ocelot => {
                ocelot::data(&cx.mob.mob().species).is_some_and(|data| !data.trusting)
            }
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.gate_open(cx) && self.avoid.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.gate_open(cx) && self.avoid.can_continue(cx)
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.avoid.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.avoid.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.avoid.tick(cx);
    }
}

/// `CatRelaxOnOwnerGoal`: lies near a sleeping owner, then gives the morning gift on waking.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RelaxOnOwner {
    /// `ownerPlayer`: the owner's player entity id.
    pub owner: Option<i32>,
    /// `goalPos`: where the cat lies.
    pub goal_pos: Option<BlockPos>,
    /// `onBedTicks`.
    pub on_bed_ticks: i32,
    /// The owner's sleep timer last seen (the wake-up notification refines it).
    pub sleep_timer: i32,
}

impl RelaxOnOwner {
    /// The goal's flags (none, like the vanilla goal).
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "CatRelaxOnOwnerGoal"
    }

    /// `spaceIsOccupied`: another cat within two blocks of the goal that is lying or
    /// relaxed.
    fn space_is_occupied(&self, cx: &mut AiCx<'_, '_>) -> bool {
        use crate::entity::EntityKind;

        let Some(goal) = self.goal_pos else {
            return false;
        };
        let area = [
            f64::from(goal.x) - 2.0,
            f64::from(goal.y) - 2.0,
            f64::from(goal.z) - 2.0,
            f64::from(goal.x) + 3.0,
            f64::from(goal.y) + 3.0,
            f64::from(goal.z) + 3.0,
        ];
        let cat_type = crate::entity::types::type_id("minecraft:cat").unwrap_or(i32::MIN);
        let own = cx.mob.id;
        let cats = cx.mob.living_in_of(
            &area,
            &|type_id, _| type_id == cat_type,
            &mut |facts| !matches!(facts.entity, EntityRef::Stored(id) if id == own),
        );
        for facts in cats {
            let EntityRef::Stored(id) = facts.entity else {
                continue;
            };
            let Some(entity) = cx.mob.world.context_ref().entities.get(id) else {
                continue;
            };
            let EntityKind::Mob(mob) = &entity.kind else {
                continue;
            };
            if cat::data(&mob.species).is_some_and(|data| data.lying || data.relax_state_one) {
                return true;
            }
        }
        false
    }

    /// `canUse`: a tamed, not ordered cat whose owner (a player) sleeps nearby on a
    /// `#cats_can_lie_on` block with room beside.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        use crate::blocks::families::state;

        let Some(data) = cat::data(&cx.mob.mob().species) else {
            return false;
        };
        let (tame, sitting) = (data.tame.tame, data.tame.sitting);
        if !tame || sitting {
            return false;
        }
        let Some(owner) = data.tame.owner_entity(cx.mob) else {
            return false;
        };
        let EntityRef::Player(owner_id) = owner else {
            return false;
        };
        self.owner = Some(owner_id);
        let Some(sleep) = cx.mob.players.sleeping(owner_id) else {
            return false;
        };
        self.sleep_timer = sleep.timer;
        let Some(facts) = cx.mob.living(owner) else {
            return false;
        };
        if dist_sqr(cx.mob.base().pos, facts.pos) > 100.0 {
            return false;
        }
        let bed = cx.mob.world.state(sleep.pos);
        if !state::in_static_tag(bed, "minecraft:cats_can_lie_on") {
            return false;
        }
        let goal = match state::get_dir(bed, "facing") {
            Some(facing) => crate::world::relative(sleep.pos, facing.opposite()),
            None => sleep.pos,
        };
        self.goal_pos = Some(goal);
        !self.space_is_occupied(cx)
    }

    /// `canContinueToUse`: still tamed and free, the owner still sleeping, the spot free.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(owner) = self.owner else {
            return false;
        };
        let allowed = cat::data(&cx.mob.mob().species)
            .is_some_and(|data| data.tame.tame && !data.tame.sitting);
        if !allowed {
            return false;
        }
        let Some(sleep) = cx.mob.players.sleeping(owner) else {
            return false;
        };
        self.sleep_timer = sleep.timer;
        self.goal_pos.is_some() && !self.space_is_occupied(cx)
    }

    /// `start`: stands up and walks to the spot.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(goal) = self.goal_pos else {
            return;
        };
        cat::set_in_sitting_pose(cx.mob, false);
        cx.nav.move_to_pos(
            cx.mob,
            f64::from(goal.x),
            f64::from(goal.y),
            f64::from(goal.z),
            1.1,
        );
    }

    /// `stop`: leaves the pose, and gives the morning gift when the owner woke after at
    /// least five seconds of sleep, with the level's chance.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cat::set_lying(cx.mob, false);
        let timer = match self.owner {
            Some(owner) => cx
                .mob
                .players
                .take_wake_up(owner)
                .map_or(self.sleep_timer, |sleep| sleep.timer),
            None => self.sleep_timer,
        };
        if timer >= 100 && cx.mob.l().next_float() < cat::CAT_WAKING_UP_GIFT_CHANCE {
            cat::give_morning_gift(cx.mob);
        }
        self.on_bed_ticks = 0;
        cat::set_relax_state_one(cx.mob, false);
        cx.nav.stop();
    }

    /// `tick`: walks to the spot, then relaxes and finally lies while close to the owner.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let (Some(owner), Some(goal)) = (self.owner, self.goal_pos) else {
            return;
        };
        cat::set_in_sitting_pose(cx.mob, false);
        cx.nav.move_to_pos(
            cx.mob,
            f64::from(goal.x),
            f64::from(goal.y),
            f64::from(goal.z),
            1.1,
        );
        let close = cx
            .mob
            .living(EntityRef::Player(owner))
            .is_some_and(|facts| dist_sqr(cx.mob.base().pos, facts.pos) < 2.5);
        if close {
            self.on_bed_ticks += 1;
            if self.on_bed_ticks > reduced_tick_delay(16) {
                cat::set_lying(cx.mob, true);
                cat::set_relax_state_one(cx.mob, false);
            } else {
                cx.look
                    .set_look_at_entity(cx.mob, EntityRef::Player(owner), 45.0, 45.0);
                cat::set_relax_state_one(cx.mob, true);
            }
        } else {
            cat::set_lying(cx.mob, false);
        }
    }
}

/// `OcelotAttackGoal`: chases the target at a distance-dependent speed and bites in reach.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OcelotAttack {
    /// `target`.
    pub target: Option<EntityRef>,
    /// `attackTime`.
    pub attack_time: i32,
}

impl OcelotAttack {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | super::LOOK
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "OcelotAttackGoal"
    }

    /// `canUse`: the mob's target becomes the goal's.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = cx.mob.target() else {
            return false;
        };
        self.target = Some(target);
        true
    }

    /// `canContinueToUse`: the target alive, within 225, and the path not done (or usable).
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if !facts.alive {
            return false;
        }
        if dist_sqr(cx.mob.base().pos, facts.pos) > 225.0 {
            return false;
        }
        !cx.nav.is_done() || self.can_use(cx)
    }

    /// `start`: nothing.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = cx;
    }

    /// `stop`: forgets the target and stops.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.target = None;
        cx.nav.stop();
    }

    /// `tick`: look at the target, chase at 1.33 in the 4..16 ring, 0.6 closer, 0.8 farther,
    /// and bite every 20 ticks in reach.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(target) = self.target else {
            return;
        };
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        cx.look.set_look_at_entity(cx.mob, target, 30.0, 30.0);
        let width = f64::from(cx.mob.base().width);
        let melee = width * 2.0 * (width * 2.0);
        let dist = dist_sqr(cx.mob.base().pos, facts.pos);
        let speed = if dist > melee && dist < 16.0 {
            1.33
        } else if dist < 225.0 {
            0.6
        } else {
            0.8
        };
        cx.nav.move_to_entity(cx.mob, target, speed);
        self.attack_time = (self.attack_time - 1).max(0);
        if dist <= melee && self.attack_time <= 0 {
            self.attack_time = 20;
            crate::entity::mob::attack::do_hurt_target(cx.mob, target);
        }
    }
}
