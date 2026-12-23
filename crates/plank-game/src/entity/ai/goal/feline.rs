//! The feline goals (M11d CT): the cat's and ocelot's own goals of the goal library.
//!
//! Implemented here: `CatLieOnBlockGoal` and `CatSitOnBlockGoal` (both `MoveToBlockGoal`s),
//! `CatTemptGoal` / `OcelotTemptGoal`, the avoid-players goal gated on the tame/trust flag,
//! `OcelotAttackGoal` and `CatRelaxOnOwnerGoal` (with the morning gift). The pets' shared
//! `SitWhenOrderedToGoal` and `FollowOwnerGoal` are in [`super::tame`].
//!
//! The registrations also add the hunting targets: an untamed cat goes for rabbits and baby
//! turtles on land, an ocelot for chickens and baby turtles on land.
//!
//! Not here yet (known differences): the cat's scare of creepers (the creeper's own avoid
//! goals already cover it).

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
    use super::target::{EntityClass, TargetSelector};

    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(1, GoalKind::Panic(PanicGoal::new(1.5)));
    goals.add(
        2,
        GoalKind::SitWhenOrderedTo(super::tame::SitWhenOrderedToGoal::new()),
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
        GoalKind::FollowOwner(super::tame::FollowOwnerGoal::new(1.0, 10.0, 5.0)),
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

    let rabbit = crate::entity::types::type_id("minecraft:rabbit").unwrap_or(-1);
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::NonTameRandomTarget(super::tame::NonTameRandomTargetGoal::new(
            EntityClass::Exact(rabbit),
            false,
            TargetSelector::None,
        )),
    );
    targets.add(
        1,
        GoalKind::NonTameRandomTarget(super::tame::NonTameRandomTargetGoal::new(
            EntityClass::Turtle,
            false,
            TargetSelector::TurtleBabyOnLand,
        )),
    );
}

/// `registerGoals` of `Ocelot`.
pub fn register_ocelot_goals(ai: &mut crate::entity::ai::MobAi, _type_id: i32) {
    use super::GoalKind;
    use super::animal::BreedGoal;
    use super::look::LookAtPlayerGoal;
    use super::movement::{FloatGoal, RandomStrollGoal};
    use super::target::{EntityClass, NearestAttackableTargetGoal, TargetSelector};

    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(3, GoalKind::Feline(FelineGoal::Tempt(Tempt::ocelot(0.6))));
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

    let chicken = crate::entity::types::type_id("minecraft:chicken").unwrap_or(-1);
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Exact(chicken),
            false,
        )),
    );
    targets.add(
        1,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Turtle,
            10,
            false,
            false,
            TargetSelector::TurtleBabyOnLand,
        )),
    );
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
        let chosen_block = self.block_pos;
        let resting_spot = plank_types::Vec3::new(
            f64::from(chosen_block.x) + 0.5,
            f64::from(chosen_block.y) + 1.0,
            f64::from(chosen_block.z) + 0.5,
        );
        cx.nav.move_to_pos(
            cx.mob,
            resting_spot.x,
            resting_spot.y,
            resting_spot.z,
            self.speed,
        );
        self.try_ticks = 0;
        self.max_stay_ticks = super::block::stay_ticks(cx.mob.e());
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

    /// `new OcelotTemptGoal(ocelot, 0.6, #ocelot_food, true)`.
    pub fn ocelot(speed: f64) -> Self {
        let type_id = crate::entity::types::type_id("minecraft:ocelot").unwrap_or(0);
        Self {
            tempt: TemptGoal::new(speed, type_id, true),
            gate: TemptGate::Ocelot,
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

    /// Whether the kind gate allows the goal: `CatTemptGoal` only for an untamed cat.
    fn gate_open(&self, cx: &AiCx<'_, '_>) -> bool {
        match self.gate {
            TemptGate::Cat => cat::data(&cx.mob.mob().species).is_some_and(|data| !data.tame.tame),
            TemptGate::Ocelot => true,
        }
    }

    /// `canScare` beside the goal's flag: a cat not for its selected player, an ocelot only
    /// while it does not trust players.
    fn can_scare(&self, cx: &AiCx<'_, '_>) -> bool {
        match self.gate {
            TemptGate::Cat => self
                .selected_player
                .is_none_or(|selected| Some(selected) != self.tempt.player),
            TemptGate::Ocelot => {
                ocelot::data(&cx.mob.mob().species).is_some_and(|data| !data.trusting)
            }
        }
    }

    /// `canUse`: the gate, then the tempt goal.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.gate_open(cx) && self.tempt.can_use(cx)
    }

    /// `canContinueToUse`: the kind gate, then the tempt goal with the kind's `canScare`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let scare = self.tempt.can_scare;
        self.tempt.can_scare = scare && self.can_scare(cx);
        let keep = self.gate_open(cx) && self.tempt.can_continue(cx);
        self.tempt.can_scare = scare;
        keep
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.tempt.start(cx);
        Self::mark_tempted(cx, true);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.tempt.stop(cx);
        Self::mark_tempted(cx, false);
    }

    /// Records on an ocelot whether its tempt goal runs, which its interaction asks.
    fn mark_tempted(cx: &mut AiCx<'_, '_>, running: bool) {
        if let Some(data) = ocelot::data_mut(&mut cx.mob.mob_mut().species) {
            data.tempted = running;
        }
    }

    /// `tick`: the tempt goal, then a cat's selected player by two chance draws.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.tempt.tick(cx);
        if self.gate == TemptGate::Ocelot {
            return;
        }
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

    /// Works out the resting pose for this tick once the owner's closeness is known.
    fn settle_beside_owner(&mut self, cx: &mut AiCx<'_, '_>, owner: i32, owner_nearby: bool) {
        if !owner_nearby {
            cat::set_lying(cx.mob, false);
            return;
        }
        self.on_bed_ticks += 1;
        let ticks_before_lying_down = reduced_tick_delay(16);
        if self.on_bed_ticks > ticks_before_lying_down {
            cat::set_lying(cx.mob, true);
            cat::set_relax_state_one(cx.mob, false);
            return;
        }
        cx.look
            .set_look_at_entity(cx.mob, EntityRef::Player(owner), 45.0, 45.0);
        cat::set_relax_state_one(cx.mob, true);
    }

    /// `tick`: walks to the spot, then relaxes and finally lies while close to the owner.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let (Some(owner), Some(resting_spot)) = (self.owner, self.goal_pos) else {
            return;
        };
        cat::set_in_sitting_pose(cx.mob, false);
        cx.nav.move_to_pos(
            cx.mob,
            f64::from(resting_spot.x),
            f64::from(resting_spot.y),
            f64::from(resting_spot.z),
            1.1,
        );
        // Strict bound: a squared owner gap of exactly 2.5 is not close enough.
        let owner_nearby = cx
            .mob
            .living(EntityRef::Player(owner))
            .is_some_and(|owner_snapshot| dist_sqr(cx.mob.base().pos, owner_snapshot.pos) < 2.5);
        self.settle_beside_owner(cx, owner, owner_nearby);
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
        let Some(prey) = self.target else {
            return;
        };
        let Some(prey_snapshot) = cx.mob.living(prey) else {
            return;
        };
        // The pace depends only on the gap and the bite reach: far prey are
        // closed on slowly, close prey likewise, and the middle ring is fast.
        let pace_for_gap = |gap_sqr: f64, reach_sqr: f64| {
            let mut pace = 0.8;
            if gap_sqr < 225.0 {
                pace = 0.6;
            }
            if gap_sqr > reach_sqr && gap_sqr < 16.0 {
                pace = 1.33;
            }
            pace
        };
        // The look comes before any movement toward the prey.
        cx.look.set_look_at_entity(cx.mob, prey, 30.0, 30.0);
        let hunter_pos = cx.mob.base().pos;
        let body_width = f64::from(cx.mob.base().width);
        let bite_reach_sqr = body_width * 2.0 * (body_width * 2.0);
        let prey_gap_sqr = dist_sqr(hunter_pos, prey_snapshot.pos);
        cx.nav
            .move_to_entity(cx.mob, prey, pace_for_gap(prey_gap_sqr, bite_reach_sqr));
        self.attack_time = (self.attack_time - 1).max(0);
        if prey_gap_sqr > bite_reach_sqr || self.attack_time > 0 {
            return;
        }
        self.attack_time = 20;
        crate::entity::mob::attack::do_hurt_target(cx.mob, prey);
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test data pins exact float values"
)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::ai::NavRequest;
    use crate::entity::ai::test_support::Harness;
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;
    use crate::world::BlockWorld;
    use crate::world::PlayerFacts;

    /// The cat flags as `(lying, sitting pose, relax state one)`.
    fn cat_flags(h: &mut Harness) -> (bool, bool, bool) {
        h.mob(|cx| {
            cat::data(&cx.mob().species).map_or((false, false, false), |data| {
                (data.lying, data.in_sitting_pose, data.relax_state_one)
            })
        })
    }

    /// Moves a stored mob to a new position.
    fn move_mob(h: &mut Harness, id: i32, pos: Vec3) {
        h.world.context().entities.get_mut(id).unwrap().base.pos = pos;
    }

    /// Sets a stored mob's health.
    fn set_health(h: &mut Harness, id: i32, health: f32) {
        let entity = h.world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        mob.living.health = health;
    }

    /// Counts dropped items in the harness level.
    fn item_count(h: &Harness) -> usize {
        h.world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| matches!(entity.kind, crate::entity::EntityKind::Item(_)))
            .count()
    }

    #[test]
    fn ocelot_continue_keeps_strict_range_and_navigation_short_circuit() {
        let mut h = Harness::new("minecraft:ocelot", Vec3::new(0.5, 64.0, 0.5));
        let prey = h
            .world
            .add_mob("minecraft:chicken", Vec3::new(15.5, 64.0, 0.5));
        let prey_ref = EntityRef::Stored(prey);
        let mut goal = OcelotAttack {
            target: Some(prey_ref),
            ..OcelotAttack::default()
        };
        // Squared gap exactly 225 still continues while navigation is running; the mob
        // has no target of its own, so a can-use check here would end the goal.
        assert!(h.run(|cx| goal.can_continue(cx)));
        // Past 225 the chase ends.
        move_mob(&mut h, prey, Vec3::new(16.0, 64.0, 0.5));
        assert!(!h.run(|cx| goal.can_continue(cx)));
        // A dead prey in range ends the chase.
        move_mob(&mut h, prey, Vec3::new(1.5, 64.0, 0.5));
        set_health(&mut h, prey, 0.0);
        assert!(!h.run(|cx| goal.can_continue(cx)));
        set_health(&mut h, prey, 10.0);
        // With navigation done, the goal re-checks can-use: no mob target, no continue.
        h.nav.done = true;
        assert!(!h.run(|cx| goal.can_continue(cx)));
        // Once the mob targets the prey, the done navigation continues via can-use.
        h.run(|cx| {
            cx.mob
                .set_target(Some(prey_ref), crate::hooks::TargetReason::ClosestEntity);
        });
        assert!(h.run(|cx| goal.can_continue(cx)));
        assert_eq!(goal.target, Some(prey_ref));
    }

    /// Runs one ocelot tick with the prey `offset` east of the ocelot.
    fn ocelot_tick_at(offset: f64, attack_time: i32) -> (f64, i32) {
        let mut h = Harness::new("minecraft:ocelot", Vec3::new(0.5, 64.0, 0.5));
        let prey = h
            .world
            .add_mob("minecraft:chicken", Vec3::new(0.5 + offset, 64.0, 0.5));
        let mut goal = OcelotAttack {
            target: Some(EntityRef::Stored(prey)),
            attack_time,
        };
        h.run(|cx| goal.tick(cx));
        let speed = match h.nav.requests.last() {
            Some(NavRequest::MoveToEntity { speed, .. }) => *speed,
            other => panic!("a move to the prey, got {other:?}"),
        };
        (speed, goal.attack_time)
    }

    #[test]
    fn ocelot_tick_speed_cases_keep_their_boundaries() {
        // Inside the 4..16 ring (squared) the pace is the fast one, and the timer ticks.
        let (speed, attack_time) = ocelot_tick_at(3.0, 5);
        assert_eq!(speed.to_bits(), 1.33f64.to_bits());
        assert_eq!(attack_time, 4);
        // Squared gap exactly 16 is outside the fast ring.
        let (speed, _) = ocelot_tick_at(4.0, 5);
        assert_eq!(speed.to_bits(), 0.6f64.to_bits());
        // Squared gap exactly 225 falls back to the far pace.
        let (speed, _) = ocelot_tick_at(15.0, 5);
        assert_eq!(speed.to_bits(), 0.8f64.to_bits());
        // In bite reach the pace is the close one and the bite resets the timer.
        let (speed, attack_time) = ocelot_tick_at(1.0, 0);
        assert_eq!(speed.to_bits(), 0.6f64.to_bits());
        assert_eq!(attack_time, 20);
    }

    #[test]
    fn move_to_block_start_moves_then_draws_the_stay_length() {
        let mut expected_rng = JavaRandom::new(42);
        let inner = expected_rng.next_int(1200);
        let expected_stay = expected_rng.next_int(inner + 1200) + 1200;
        let mut h = Harness::new("minecraft:cat", Vec3::new(0.5, 64.0, 0.5));
        h.run(|cx| cat::set_in_sitting_pose(cx.mob, true));
        h.world.context().entity_random = JavaRandom::new(42);
        let mut goal = MoveToBlock::lie();
        goal.block_pos = BlockPos::new(2, 61, 0);
        goal.try_ticks = 77;
        h.run(|cx| goal.start(cx));
        assert_eq!(goal.try_ticks, 0);
        assert_eq!(goal.max_stay_ticks, expected_stay);
        assert!(!cat_flags(&mut h).1, "the sitting pose clears in start");
        match h.nav.requests.as_slice() {
            [NavRequest::MoveToPos { x, y, z, speed }] => {
                assert_eq!(x.to_bits(), 2.5f64.to_bits());
                assert_eq!(y.to_bits(), 62.0f64.to_bits());
                assert_eq!(z.to_bits(), 0.5f64.to_bits());
                assert_eq!(speed.to_bits(), 1.1f64.to_bits());
            }
            other => panic!("one move to the block, got {other:?}"),
        }
    }

    #[test]
    fn relax_stop_gates_the_gift_draw_on_the_sleep_timer_threshold() {
        // Below the threshold the chance is never rolled: the next draw is still first.
        let mut h = Harness::new("minecraft:cat", Vec3::new(0.5, 64.0, 0.5));
        h.run(|cx| {
            cat::set_lying(cx.mob, true);
            cat::set_relax_state_one(cx.mob, true);
        });
        h.world.context().random = LegacyRandom::new(42);
        let mut goal = RelaxOnOwner {
            goal_pos: Some(BlockPos::new(2, 64, 0)),
            on_bed_ticks: 7,
            sleep_timer: 99,
            ..RelaxOnOwner::default()
        };
        h.run(|cx| goal.stop(cx));
        let (lying, _, relax) = cat_flags(&mut h);
        assert!(!lying && !relax);
        assert_eq!(goal.on_bed_ticks, 0);
        assert_eq!(item_count(&h), 0);
        assert!(matches!(h.nav.requests.last(), Some(NavRequest::Stop)));
        let after = h.world.context().random.next_float();
        let first = LegacyRandom::new(42).next_float();
        assert_eq!(after.to_bits(), first.to_bits(), "no draw consumed");

        // At the threshold the remembered timer rolls the chance and drops the gift.
        let seed = (0..1_000_000)
            .find(|seed| LegacyRandom::new(*seed).next_float() < 0.7)
            .unwrap();
        let mut h = Harness::new("minecraft:cat", Vec3::new(0.5, 64.0, 0.5));
        h.run(|cx| cat::set_lying(cx.mob, true));
        h.world.context().random = LegacyRandom::new(seed);
        let mut goal = RelaxOnOwner {
            goal_pos: Some(BlockPos::new(2, 64, 0)),
            sleep_timer: 100,
            ..RelaxOnOwner::default()
        };
        h.run(|cx| goal.stop(cx));
        assert!(!cat_flags(&mut h).0);
        assert!(item_count(&h) > 0, "the morning gift drops an item");
    }

    #[test]
    fn relax_tick_owner_distance_boundary_and_settle_counter() {
        // Squared owner gap exactly 2.5 is not close: stand, walk, counter untouched.
        let mut h = Harness::new("minecraft:cat", Vec3::new(0.5, 64.0, 0.5));
        h.run(|cx| {
            cat::set_in_sitting_pose(cx.mob, true);
            cat::set_lying(cx.mob, true);
        });
        h.world
            .set_players(vec![PlayerFacts::standing(900, Vec3::new(2.0, 64.0, 1.0))]);
        let mut goal = RelaxOnOwner {
            owner: Some(900),
            goal_pos: Some(BlockPos::new(2, 64, 0)),
            on_bed_ticks: 5,
            ..RelaxOnOwner::default()
        };
        h.run(|cx| goal.tick(cx));
        let (lying, sitting, _) = cat_flags(&mut h);
        assert!(!lying && !sitting);
        assert_eq!(goal.on_bed_ticks, 5);
        assert!(matches!(
            h.nav.requests.as_slice(),
            [NavRequest::MoveToPos { x, y, z, speed }]
                if x.to_bits() == 2.0f64.to_bits()
                    && y.to_bits() == 64.0f64.to_bits()
                    && z.to_bits() == 0.0f64.to_bits()
                    && speed.to_bits() == 1.1f64.to_bits()
        ));

        // Close owner: the counter must pass the halved delay before lying down.
        let mut h = Harness::new("minecraft:cat", Vec3::new(0.5, 64.0, 0.5));
        h.world
            .set_players(vec![PlayerFacts::standing(900, Vec3::new(1.5, 64.0, 0.5))]);
        let mut goal = RelaxOnOwner {
            owner: Some(900),
            goal_pos: Some(BlockPos::new(2, 64, 0)),
            on_bed_ticks: 7,
            ..RelaxOnOwner::default()
        };
        h.run(|cx| goal.tick(cx));
        assert_eq!(goal.on_bed_ticks, 8);
        let (lying, _, relax) = cat_flags(&mut h);
        assert!(!lying && relax, "eight ticks only reaches the threshold");
        h.run(|cx| goal.tick(cx));
        assert_eq!(goal.on_bed_ticks, 9);
        let (lying, _, relax) = cat_flags(&mut h);
        assert!(lying && !relax, "the ninth tick lies down");
    }
}
