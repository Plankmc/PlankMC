//! `minecraft:guardian` (M11c1 GS) and what the elder guardian shares with it
//! ([`super::elder_guardian`] calls these functions).
//!
//! **Goals** ([`register_goals`], insertion order): the beam attack (4), move towards the home
//! (5, `MOVE | LOOK`), the stroll (7, interval 80, the elder's 400, `MOVE | LOOK`), look at
//! players within 8 (8), look at other guardians within 12 with probability 0.01 (8), random
//! look around (9); target: the nearest living entity within the follow range that is a
//! player, a squid (glow squids too) or an axolotl farther than 3 blocks (1, interval 10,
//! must see). The constructor draws one `E.nextFloat` (the client's tail animation) after the
//! goals.
//!
//! **The beam** ([`GuardianAttack`]): with a live target the goal starts at −10, stops the
//! navigation and looks at it; each tick it stops the navigation and looks at it again, loses
//! the target without line of sight, and otherwise counts up. At 0 the target's id goes into
//! the synched `DATA_ID_ATTACK_TARGET` (entity event 21 when not silent); at the attack
//! duration (80, the elder's 60) it deals `indirect_magic` 1 (+2 on hard, +2 for the elder),
//! then its melee attack (`doHurtTarget`, attack damage 6, the elder's 8), and forgets the
//! target. A guardian stops when its target comes within 3 blocks (the elder keeps going).
//! Stopping clears the beam target and the target and triggers the stroll.
//!
//! **Movement**: water navigation (`GuardianMoveControl`): moving towards a wanted position
//! turns the yaw by at most 90°, eases the speed toward `speedModifier × speed` by 0.125, adds
//! a bob (`sin((tickCount + id) × 0.5) × 0.05` sideways along the yaw, `sin((tickCount + id) ×
//! 0.75) × 0.05 × (sin + cos) × 0.25` up) and `speed × dy × 0.1`, eases its look toward 2
//! blocks ahead and sets the synched `moving` flag; otherwise the speed is 0 and the flag is
//! cleared. In water it travels with 0.1 of the input, ×0.9, and sinks by 0.005 a tick when
//! neither moving nor targeting. Its air is kept full in water. On land, on the ground it
//! flops: `((E.f × 2 − 1) × 0.4, 0.5, (E.f × 2 − 1) × 0.4)` is added, the yaw becomes
//! `E.f × 360` and it leaves the ground. With a beam target its yaw follows its head.
//!
//! **Spikes** ([`before_hurt`]): when not moving, a living direct attacker takes 2 `thorns`
//! damage before the guardian's own hurt, unless the source is `thorns` or in
//! `#avoids_guardian_thorns`; any hurt triggers the stroll. The water value of a walk target
//! is `10 + light cost`; the ambient interval is 160; the sounds have water and land forms;
//! the head pitch reaches 180°; the reward is 10 experience.
//!
//! **Spawn rule** ([`check_spawn_rules`]): `L.nextInt(20) == 0` or no sky seen from below the
//! water, not peaceful, the cell in water (any cell for a spawner) and water below. Ocean
//! monuments add guardians through their structure spawn list (natural spawning).

use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, LookControl, MoveControl, MoveOperation, rotlerp};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::target::{
    EntityClass, FOLLOW_RANGE, NearestAttackableTargetGoal, TargetSelector, dist_sqr, inflate,
};
use crate::entity::ai::goal::{Flags, GoalKind, LOOK, MOVE, TARGET, reduced_tick_delay};
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts, MobAi, random_pos};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::hooks::TargetReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Guardian`'s (and `ElderGuardian`'s) fields. Nothing is saved: the beam target and the
/// moving flag are synched only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuardianData {
    /// `isInWater()` at the last `aiStep` (the water and land sounds).
    pub in_water: bool,
    /// `randomStrollGoal.trigger()` waiting for the stroll's next `canUse`.
    pub stroll_trigger: bool,
}

impl GuardianData {
    /// `readAdditionalSaveData`'s species part (none).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// `Guardian.ATTACK_TIME`.
pub const ATTACK_DURATION: i32 = 80;
/// `ElderGuardian.getAttackDuration`.
pub const ELDER_ATTACK_DURATION: i32 = 60;
/// The spikes' thorns damage.
pub const SPIKES_DAMAGE: f32 = 2.0;
/// `getAmbientSoundInterval`.
pub const AMBIENT_INTERVAL: i32 = 160;
/// `getMaxHeadXRot`.
pub const MAX_HEAD_X_ROT: f32 = 180.0;
/// Entity event 21: the guardian's attack sound.
const ATTACK_SOUND_EVENT: i8 = 21;

/// Whether `species` is a guardian or an elder guardian.
pub const fn is_guardian(species: &Species) -> bool {
    matches!(species, Species::Guardian(_) | Species::ElderGuardian(_))
}

/// The guardian fields of a guardian or an elder guardian.
pub fn data(species: &Species) -> Option<&GuardianData> {
    match species {
        Species::Guardian(data) | Species::ElderGuardian(data) => Some(data),
        _ => None,
    }
}

/// The guardian fields of a guardian or an elder guardian, mutable.
pub fn data_mut(species: &mut Species) -> Option<&mut GuardianData> {
    match species {
        Species::Guardian(data) | Species::ElderGuardian(data) => Some(data),
        _ => None,
    }
}

const fn is_elder(species: &Species) -> bool {
    matches!(species, Species::ElderGuardian(_))
}

// =============================================================================================
// Synched data
// =============================================================================================

/// Sets the synched value `name` of mob `id` (unchanged values stay clean).
fn set_synched(world: &mut dyn BlockWorld, id: i32, name: &str, value: DataValue) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    if let Some(slot) = index(type_id, name) {
        entity.base.data.set_typed(type_id, slot, value);
    }
}

/// `isMoving()`: the synched `DATA_ID_MOVING`.
pub fn is_moving(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    index(entity.base.type_id, "DATA_ID_MOVING")
        .and_then(|slot| entity.base.data.get(slot))
        .is_some_and(|value| *value == DataValue::Boolean(true))
}

/// `setMoving(value)`.
pub fn set_moving(world: &mut dyn BlockWorld, id: i32, value: bool) {
    set_synched(world, id, "DATA_ID_MOVING", DataValue::Boolean(value));
}

/// The synched `DATA_ID_ATTACK_TARGET`: the beam target's entity id, 0 for none.
pub fn active_attack_target(world: &dyn BlockWorld, id: i32) -> i32 {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return 0;
    };
    match index(entity.base.type_id, "DATA_ID_ATTACK_TARGET")
        .and_then(|slot| entity.base.data.get(slot))
    {
        Some(DataValue::Int(target)) => *target,
        _ => 0,
    }
}

/// `setActiveAttackTarget(entityId)`.
fn set_active_attack_target(world: &mut dyn BlockWorld, id: i32, target: i32) {
    set_synched(world, id, "DATA_ID_ATTACK_TARGET", DataValue::Int(target));
}

/// The synched values the record decides (none: the moving flag and the beam target change
/// during the tick).
pub fn sync_data(type_id: i32, data: &GuardianData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

// =============================================================================================
// Goals
// =============================================================================================

/// `Guardian.registerGoals` (see the module documentation); the elder's stroll interval is
/// 400 (its constructor's `setInterval`).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let elder = crate::entity::types::type_name(type_id) == Some("minecraft:elder_guardian");
    let goals = &mut ai.goals;
    goals.add(
        4,
        GoalKind::Guardian(GuardianGoal::Attack(GuardianAttack::new(elder))),
    );
    goals.add(
        5,
        GoalKind::Guardian(GuardianGoal::MoveTowardsRestriction(
            MoveTowardsRestriction::NEW,
        )),
    );
    let mut stroll = RandomStrollGoal::new(1.0);
    stroll.interval = if elder { 400 } else { 80 };
    goals.add(7, GoalKind::Guardian(GuardianGoal::Stroll(stroll)));
    goals.add(
        8,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        8,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::with(
            EntityClass::Guardian,
            12.0,
            0.01,
            false,
        )),
    );
    goals.add(
        9,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    ai.targets.add(
        1,
        GoalKind::Guardian(GuardianGoal::Target(GuardianTarget::NEW)),
    );
}

/// The constructor's draw from `E` after the goals: the client's tail animation
/// (`random.nextFloat()`).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = ai;
    let _ = e.next_float();
}

/// The guardians' goals.
#[derive(Debug, Clone, PartialEq)]
pub enum GuardianGoal {
    /// `GuardianAttackGoal`.
    Attack(GuardianAttack),
    /// `MoveTowardsRestrictionGoal` (speed 1, `MOVE | LOOK`).
    MoveTowardsRestriction(MoveTowardsRestriction),
    /// The `RandomStrollGoal` with `MOVE | LOOK`; its trigger is [`GuardianData`]'s.
    Stroll(RandomStrollGoal),
    /// The `NearestAttackableTargetGoal<LivingEntity>` with `GuardianAttackSelector`.
    Target(GuardianTarget),
}

impl GuardianGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::Attack(GuardianAttack::new(false)),
        Self::MoveTowardsRestriction(MoveTowardsRestriction::NEW),
        Self::Stroll(RandomStrollGoal {
            speed: 1.0,
            interval: 80,
            check_no_action_time: true,
            water_avoiding: false,
            probability: 0.001,
            force_trigger: false,
            wanted: Vec3::ZERO,
        }),
        Self::Target(GuardianTarget::NEW),
    ];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Attack(_) | Self::MoveTowardsRestriction(_) | Self::Stroll(_) => MOVE | LOOK,
            Self::Target(_) => TARGET,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Attack(_) => "GuardianAttackGoal",
            Self::MoveTowardsRestriction(_) => "MoveTowardsRestrictionGoal",
            Self::Stroll(_) => "RandomStrollGoal",
            Self::Target(_) => "NearestAttackableTargetGoal",
        }
    }

    /// `canUse` (never for another mob).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !is_guardian(&cx.mob.mob().species) {
            return false;
        }
        match self {
            Self::Attack(_) => GuardianAttack::can_use(cx),
            Self::MoveTowardsRestriction(goal) => goal.can_use(cx),
            Self::Stroll(goal) => {
                if let Some(data) = data_mut(&mut cx.mob.mob_mut().species)
                    && std::mem::take(&mut data.stroll_trigger)
                {
                    goal.trigger();
                }
                goal.can_use(cx)
            }
            Self::Target(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack(goal) => goal.can_continue(cx),
            Self::MoveTowardsRestriction(_) => !cx.nav.is_done(),
            Self::Stroll(goal) => goal.can_continue(cx),
            Self::Target(goal) => goal.inner.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.start(cx),
            Self::MoveTowardsRestriction(goal) => {
                let Vec3 { x, y, z } = goal.wanted;
                cx.nav.move_to_pos(cx.mob, x, y, z, 1.0);
            }
            Self::Stroll(goal) => goal.start(cx),
            Self::Target(goal) => goal.inner.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(_) => GuardianAttack::stop(cx),
            Self::MoveTowardsRestriction(_) => {}
            Self::Stroll(goal) => goal.stop(cx),
            Self::Target(goal) => goal.inner.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Self::Attack(goal) = self {
            goal.tick(cx);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::Attack(_))
    }
}

/// `GuardianAttackGoal` (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardianAttack {
    /// `attackTime`.
    pub attack_time: i32,
    /// `elder`: the goal of an elder guardian.
    pub elder: bool,
}

impl GuardianAttack {
    /// A fresh goal.
    pub const fn new(elder: bool) -> Self {
        Self {
            attack_time: 0,
            elder,
        }
    }

    /// `canUse`: a live target.
    fn can_use(cx: &mut AiCx<'_, '_>) -> bool {
        if !is_guardian(&cx.mob.mob().species) {
            return false;
        }
        cx.mob
            .target()
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| facts.alive)
    }

    /// `canContinueToUse`: `canUse`, and for a guardian the target farther than 3 blocks.
    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !Self::can_use(cx) {
            return false;
        }
        if self.elder {
            return true;
        }
        let pos = cx.mob.base().pos;
        cx.mob
            .target()
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| dist_sqr(pos, facts.pos) > 9.0)
    }

    /// `start`: −10, the navigation stops, a look at the target, a sync.
    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.attack_time = -10;
        cx.nav.stop();
        if let Some(target) = cx.mob.target() {
            cx.look.set_look_at_entity(cx.mob, target, 90.0, 90.0);
        }
        cx.mob.base_mut().needs_sync = true;
    }

    /// `stop`: no beam, no target, the stroll triggered.
    fn stop(cx: &mut AiCx<'_, '_>) {
        let id = cx.mob.id;
        set_active_attack_target(cx.mob.world, id, 0);
        cx.mob.set_target(None, TargetReason::Unknown);
        trigger_stroll(cx.mob);
    }

    /// `tick` (see the module documentation).
    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(target) = cx.mob.target() else {
            return;
        };
        cx.nav.stop();
        cx.look.set_look_at_entity(cx.mob, target, 90.0, 90.0);
        if !cx.sensing.has_line_of_sight(cx.mob, target) {
            cx.mob.set_target(None, TargetReason::Unknown);
            return;
        }
        self.attack_time += 1;
        let beam_duration = if self.elder {
            ELDER_ATTACK_DURATION
        } else {
            ATTACK_DURATION
        };
        if self.attack_time == 0 {
            let id = cx.mob.id;
            set_active_attack_target(cx.mob.world, id, target.id());
            if !cx.mob.base().silent {
                cx.mob.entity_event(ATTACK_SOUND_EVENT);
            }
        } else if self.attack_time >= beam_duration {
            self.land_beam(cx, target);
        }
    }

    /// Land the beam at full charge: the magic damage first (harder on hard
    /// difficulty and for an elder), then the bite, then the target clears.
    fn land_beam(&self, cx: &mut AiCx<'_, '_>, target: EntityRef) {
        let mut magic = 1.0;
        if cx.mob.environment().difficulty == 3 {
            magic += 2.0;
        }
        if self.elder {
            magic += 2.0;
        }
        let me = Some(EntityRef::Stored(cx.mob.id));
        let source = DamageSource {
            kind: "minecraft:indirect_magic".to_owned(),
            direct: me,
            causing: me,
            position: None,
        };
        cx.mob.hurt(target, &source, magic);
        if cx.mob.entity().is_some() {
            crate::entity::mob::attack::do_hurt_target(cx.mob, target);
        }
        if cx.mob.entity().is_some() {
            cx.mob.set_target(None, TargetReason::Unknown);
        }
    }
}

/// `randomStrollGoal.trigger()`: the stroll's next `canUse` skips its idle checks.
fn trigger_stroll(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() {
        return;
    }
    if let Some(data) = data_mut(&mut cx.mob_mut().species) {
        data.stroll_trigger = true;
    }
}

/// `MoveTowardsRestrictionGoal` (speed 1).
#[derive(Debug, Clone, PartialEq)]
pub struct MoveTowardsRestriction {
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
}

impl MoveTowardsRestriction {
    /// A fresh goal.
    pub const NEW: Self = Self { wanted: Vec3::ZERO };

    /// `canUse`: outside its home, a default random position towards the home's bottom
    /// centre (16, 7, within π/2).
    pub(crate) fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let feet_block = cx.mob.base().block_pos();
        if random_pos::is_within_home(cx.mob, feet_block) {
            return false;
        }
        let Some((home, _)) = cx.mob.mob().mob.home else {
            return false;
        };
        let BlockPos { x, y, z } = home;
        let home_bottom = Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5);
        let Some(step_to_home) = random_pos::default_pos_towards(
            cx.mob,
            &*cx.nav,
            16,
            7,
            home_bottom,
            std::f64::consts::FRAC_PI_2,
        ) else {
            return false;
        };
        self.wanted = step_to_home;
        true
    }
}

/// The guardian's target goal: `NearestAttackableTargetGoal<LivingEntity>` (interval 10, must
/// see) with `GuardianAttackSelector`: a player, a squid or an axolotl farther than 3 blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct GuardianTarget {
    /// The goal it is (its target rules and found target).
    pub inner: NearestAttackableTargetGoal,
}

impl GuardianTarget {
    /// A fresh goal.
    pub const NEW: Self = Self {
        inner: NearestAttackableTargetGoal {
            base: crate::entity::ai::goal::target::TargetBase::new(true, false),
            class: EntityClass::Player,
            random_interval: 5,
            selector: TargetSelector::None,
            target: None,
            dark_only: false,
        },
    };

    /// `canUse`: `E.nextInt(randomInterval) != 0` fails, then the search: every living entity
    /// in the follow-range box (index order) that passes the selector and the combat
    /// conditions; the nearest to the mob's (x, eye y, z) wins.
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !is_guardian(&cx.mob.mob().species) {
            return false;
        }
        let interval = reduced_tick_delay(10);
        if cx.mob.e().next_int(interval) != 0 {
            return false;
        }
        let follow = cx.mob.attribute(FOLLOW_RANGE);
        let conditions = TargetingConditions::combat().range(follow);
        let pos = cx.mob.base().pos;
        let from = Vec3::new(pos.x, cx.mob.eye_pos().y, pos.z);
        let area = inflate(cx.mob.base().bounding_box(), follow, follow, follow);
        let candidates = cx.mob.living_in_of(
            &area,
            &|type_id, is_player| is_player || is_prey(type_id),
            &mut |facts| dist_sqr(facts.pos, pos) > 9.0,
        );
        self.inner.target =
            crate::entity::ai::goal::target::nearest(cx, &candidates, &conditions, from)
                .map(|facts| facts.entity);
        self.inner.target.is_some()
    }
}

/// Whether a mob of `type_id` is a guardian's prey (`Squid`, glow squids included, or
/// `Axolotl`).
fn is_prey(type_id: i32) -> bool {
    matches!(
        crate::entity::types::type_name(type_id),
        Some("minecraft:squid" | "minecraft:glow_squid" | "minecraft:axolotl")
    )
}

// =============================================================================================
// Spawning
// =============================================================================================

/// `finalizeSpawn`: the generic one.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    fin.generic(group);
}

/// `Guardian.checkGuardianSpawnRules` (see the module documentation).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = type_id;
    if l.next_int_bounded(20) != 0 && can_see_sky_from_below_water(world, pos) {
        return false;
    }
    if world.context_ref().environment.difficulty == 0 {
        return false;
    }
    let is_water = |at: BlockPos| crate::fluids::state::fluid_state(world.state(at)).is_water();
    let spawner = matches!(
        reason,
        crate::hooks::SpawnReason::Spawner | crate::hooks::SpawnReason::TrialSpawner
    );
    (spawner || is_water(pos)) && is_water(BlockPos::new(pos.x, pos.y - 1, pos.z))
}

/// `LevelReader.canSeeSkyFromBelowWater(pos)`: at or above the sea level, the sky at `pos`;
/// below it, the sky at the sea level of the column and nothing between that blocks light
/// but liquids.
pub fn can_see_sky_from_below_water(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let sea = world.context_ref().environment.sea_level;
    let sees_sky =
        |at: BlockPos| crate::world::light::sky_light(world, at) >= crate::world::light::MAX_LIGHT;
    if pos.y >= sea {
        return sees_sky(pos);
    }
    let scan = BlockPos::new(pos.x, sea, pos.z);
    if !sees_sky(scan) {
        return false;
    }
    let table = plank_world::light::VanillaLightTable;
    let mut y = sea - 1;
    while y > pos.y {
        let state = world.state(BlockPos::new(pos.x, y, pos.z));
        let dampening = plank_world::light::LightTable::props(&table, state).dampening;
        let liquid = crate::fluids::state::is_liquid_block(state)
            || plank_data::blocks::block_of_state(state)
                .is_some_and(|block| block.name == "minecraft:bubble_column");
        if dampening > 0 && !liquid {
            return false;
        }
        y -= 1;
    }
    true
}

/// `getWalkTargetValue(pos)` of a guardian: `10 + light cost` in water, a monster's value
/// elsewhere; `None` for another mob.
pub fn walk_target_value(cx: &MobCtx<'_>, pos: BlockPos) -> Option<f32> {
    if !is_guardian(&cx.mob().species) {
        return None;
    }
    let world = cx.world.as_dyn();
    let cost = random_pos::light_cost(world, pos);
    Some(
        if crate::fluids::state::fluid_state(world.state(pos)).is_water() {
            10.0 + cost
        } else {
            -cost
        },
    )
}

// =============================================================================================
// Tick
// =============================================================================================

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// `Guardian.aiStep` before `LivingEntity.aiStep` (see the module documentation): the air in
/// water, the flop on land, the yaw on the head while beaming.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() || !cx.is_alive() {
        return;
    }
    let in_water = cx.base().physics.in_water;
    if let Some(data) = data_mut(&mut cx.mob_mut().species) {
        data.in_water = in_water;
    }
    if in_water {
        let max = super::super::tick::MAX_AIR;
        if cx.base().air != max {
            cx.base_mut().air = max;
            let type_id = cx.base().type_id;
            if let Some(slot) = index(type_id, "DATA_AIR_SUPPLY_ID") {
                cx.base_mut().data.set(slot, DataValue::Int(max));
            }
        }
    } else if cx.base().on_ground {
        let x = (cx.e().next_float() * 2.0 - 1.0) * 0.4;
        let z = (cx.e().next_float() * 2.0 - 1.0) * 0.4;
        let yaw = cx.e().next_float() * 360.0;
        let base = cx.base_mut();
        let m = base.motion;
        base.motion = Vec3::new(m.x + f64::from(x), m.y + 0.5, m.z + f64::from(z));
        base.yaw = yaw;
        base.on_ground = false;
        base.needs_sync = true;
    }
    if active_attack_target(cx.world.as_dyn(), cx.id) != 0 {
        let head = cx.mob().mob.body.head_yaw;
        cx.base_mut().yaw = head;
    }
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `tick` before the living tick: `true` when the mob left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The wanted point seen from the guardian: the gap to it, its length and the unit
/// vector along it.
struct SwimAim {
    /// The wanted point minus the guardian's position.
    gap: Vec3,
    /// The length of `gap`.
    span: f64,
    /// `gap` divided component-wise by `span`.
    unit: Vec3,
}

fn swim_aim(cx: &MobCtx<'_>, moves: &MoveControl) -> SwimAim {
    let here = cx.base().pos;
    let there = moves.wanted;
    let gap = Vec3::new(there.x - here.x, there.y - here.y, there.z - here.z);
    let span = (gap.x * gap.x + gap.y * gap.y + gap.z * gap.z).sqrt();
    SwimAim {
        unit: Vec3::new(gap.x / span, gap.y / span, gap.z / span),
        gap,
        span,
    }
}

/// The heading facing along `gap`, turned from `current` by at most a quarter turn.
/// The degree value narrows to a single-precision float before the quarter turn comes
/// off; that grouping is part of the behaviour.
#[allow(clippy::cast_possible_truncation, reason = "the narrowing is pinned")]
fn turned_heading(current: f32, gap: Vec3) -> f32 {
    let wanted = (crate::util::mth::atan2(gap.z, gap.x) * 180.0 / f64::from(std::f32::consts::PI))
        as f32
        - 90.0;
    rotlerp(current, wanted, 90.0)
}

/// The swim pace eased one eighth of the way from the current pace toward the speed
/// goal. The goal narrows from double to single precision first, then the easing is
/// single-precision; both groupings are pinned.
#[allow(clippy::cast_possible_truncation, reason = "the narrowing is pinned")]
fn eased_pace(cx: &MobCtx<'_>, moves: &MoveControl) -> f32 {
    let goal = (moves.speed_modifier * cx.attribute("minecraft:movement_speed")) as f32;
    let current = cx.mob().mob.body.speed;
    current + 0.125 * (goal - current)
}

/// The motion for one tick with the bobbing folded in: a sway along the heading and a
/// lift, both sine waves of the tick count plus the entity id, plus the pace along the
/// unit vertical. The term order and groupings (the lift times the sum of the heading
/// sines, a quarter, added before the pace term) are pinned, so the current motion is
/// folded in here rather than added to a precomputed drift afterwards.
fn bobbed_motion(cx: &MobCtx<'_>, heading: f32, pace: f32, unit_y: f64, motion: Vec3) -> Vec3 {
    let phase = f64::from(cx.base().tick_count.wrapping_add(cx.id));
    let sway = (phase * 0.5).sin() * 0.05;
    let lift = (phase * 0.75).sin() * 0.05;
    let radians = f64::from(heading * (std::f32::consts::PI / 180.0));
    let (sine, cosine) = (radians.sin(), radians.cos());
    Vec3::new(
        motion.x + sway * cosine,
        motion.y + lift * (sine + cosine) * 0.25 + f64::from(pace) * unit_y * 0.1,
        motion.z + sway * sine,
    )
}

/// The point the gaze eases toward: two blocks ahead of the feet, at the eye height
/// moved by the unit vertical over the span.
fn gaze_point(pos: Vec3, eye_y: f64, aim: &SwimAim) -> Vec3 {
    Vec3::new(
        pos.x + aim.unit.x * 2.0,
        eye_y + aim.unit.y / aim.span,
        pos.z + aim.unit.z * 2.0,
    )
}

/// Swim toward the wanted point (see the module documentation), easing the look control
/// after the motion update. Idle (no move order, or the navigation is done): the pace
/// stops and the moving flag clears.
pub fn move_control(
    cx: &mut MobCtx<'_>,
    moves: &MoveControl,
    look: &mut LookControl,
    nav_done: bool,
) {
    let swimming = moves.operation == MoveOperation::MoveTo && !nav_done;
    if !swimming {
        set_speed(cx, 0.0);
        set_moving(cx.world, cx.id, false);
        return;
    }
    let aim = swim_aim(cx, moves);
    let heading = turned_heading(cx.base().yaw, aim.gap);
    cx.base_mut().yaw = heading;
    cx.mob_mut().mob.body.body_yaw = heading;
    let pace = eased_pace(cx, moves);
    set_speed(cx, pace);
    let motion = cx.base().motion;
    let bobbed = bobbed_motion(cx, heading, pace, aim.unit.y, motion);
    cx.base_mut().motion = bobbed;
    let eye_y = cx.eye_pos().y;
    let anchor = gaze_point(cx.base().pos, eye_y, &aim);
    let previous = if look.is_looking_at_target() {
        look.wanted
    } else {
        anchor
    };
    let step = |from: f64, to: f64| from + 0.125 * (to - from);
    look.set_look_at(
        step(previous.x, anchor.x),
        step(previous.y, anchor.y),
        step(previous.z, anchor.z),
        10.0,
        40.0,
    );
    set_moving(cx.world, cx.id, true);
}

/// `Mob.setSpeed`: the speed and the forward input.
fn set_speed(cx: &mut MobCtx<'_>, speed: f32) {
    let body = &mut cx.mob_mut().mob.body;
    body.speed = speed;
    body.zza = speed;
}

/// Whether the guardian's `travelInWater` sinks it: neither moving nor targeting; `None` for
/// another mob (the travel's input, [`crate::living::travel::TravelInput::guardian_swim`]).
pub fn travel_swim(world: &dyn BlockWorld, id: i32, mob: &Mob) -> Option<bool> {
    if !is_guardian(&mob.species) {
        return None;
    }
    Some(!is_moving(world, id) && mob.mob.target.is_none())
}

// =============================================================================================
// Hurts and the rest
// =============================================================================================

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// `Guardian.hurtServer` before the living one: the spikes and the stroll's trigger (never
/// an answer of its own).
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = amount;
    let moving = is_moving(world.as_dyn(), id);
    let spiked = !moving
        && source.kind != "minecraft:thorns"
        && !source.is_tagged("minecraft:avoids_guardian_thorns")
        && source
            .direct
            .is_some_and(|direct| is_living(world.as_dyn(), direct));
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut players,
        id,
    };
    if spiked && let Some(direct) = source.direct {
        let thorns = DamageSource {
            kind: "minecraft:thorns".to_owned(),
            direct: Some(EntityRef::Stored(id)),
            causing: Some(EntityRef::Stored(id)),
            position: None,
        };
        match direct {
            // A player attacker is hurt by the application, in outbox order (D23).
            EntityRef::Player(player) => cx.world.context().events.entities.push(
                crate::entity::events::EntityEvent::PlayerHurt {
                    target: player,
                    source: thorns,
                    amount: SPIKES_DAMAGE,
                },
            ),
            EntityRef::Stored(_) => {
                cx.hurt(direct, &thorns, SPIKES_DAMAGE);
            }
        }
    }
    trigger_stroll(&mut cx);
    None
}

/// Whether `entity` is a living entity (a player or a mob).
fn is_living(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(_) => true,
        EntityRef::Stored(id) => matches!(
            world.context_ref().entities.get(id).map(|e| &e.kind),
            Some(crate::entity::EntityKind::Mob(_))
        ),
    }
}

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The guardian's sounds: the water forms in water, the land forms out of it.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let in_water = data(&mob.species).is_some_and(|data| data.in_water);
    let prefix = if is_elder(&mob.species) {
        "minecraft:entity.elder_guardian"
    } else {
        "minecraft:entity.guardian"
    };
    let suffix = if in_water { "" } else { "_land" };
    let sound = |kind: &str| super::super::sounds::sound_id(&format!("{prefix}.{kind}{suffix}"));
    MobSoundSet {
        ambient: sound("ambient"),
        hurt: sound("hurt"),
        death: sound("death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: `xpReward` 10 plus the worn items (a monster's 5 is the
/// shared base).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let base = super::super::drops::base_experience_reward(cx);
    if base > 0 { base + 5 } else { base }
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// The species' own move control through the shared hook: the guardian's runs from the mob
/// tick with its look control ([`move_control`]), so this one never does.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` (no: its `travelInWater` is the travel's
/// [`crate::living::travel::TravelInput::guardian_swim`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `canStandOnFluid(fluid)`.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep`.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `remove`, before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: `None` keeps the shared rule.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    None
}

#[cfg(test)]
#[path = "gs_tests.rs"]
mod gs_tests;
