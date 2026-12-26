//! `minecraft:blaze` (M11c1 NF): a hovering fire-immune monster that shoots small fireballs.
//!
//! **Goals** (insertion order): [`BlazeGoal::Attack`] 4, move towards restriction 5 (speed 1),
//! water-avoiding stroll 7 (speed 1, probability 0), look at players within 8 (8), random look
//! around (8); targets: hurt by (alerting others) 1, the nearest player who can be seen 2. The
//! constructor gives water a malus of -1, lava 8, and fire and the fire neighbour 0.
//!
//! **Hovering**: `aiStep` damps a fall (not on the ground, moving down) to 0.6 of the vertical
//! motion; `customServerAiStep` redraws the allowed height offset every 100 ticks
//! (`E.triangle(0.5, 6.891)`) and, while the target's eyes are above the blaze's eyes plus the
//! offset and it can attack it, pushes the vertical motion towards 0.3
//! (`y += (0.3f - y) * 0.3f`).
//!
//! **The attack goal** (every tick): within 2 blocks and in sight a melee every 20 ticks and a
//! walk to the target; within the follow range and in sight a cycle of a 60-tick charge (the
//! charged flag, synched byte bit 0), then three fireballs 6 ticks apart (level event 1018, a
//! spread of `triangle(d, 2.297 * sqrt(sqrt(distance)) * 0.5)` on each horizontal axis), then a
//! 100-tick rest; out of range, in sight for under 5 ticks, a walk to the target. It always
//! looks at the target within range. The blaze is sensitive to water and rain (1 drown
//! damage), fire immune, and has an `xpReward` of 10. A snowball deals 3 to it
//! ([`crate::entity::projectile`]); a mob's fireball sets fire only with `mob_griefing`.
//!
//! Known difference: `isOnFire` answering the charged flag is not modelled, so a charged
//! blaze does not break powder snow or lower a cauldron; the charge flag is sent, so it
//! looks the same.
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::target::{EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal};
use crate::entity::ai::goal::{Flags, GoalKind, LOOK, MOVE};
use crate::entity::ai::path::types::PathType;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Blaze`'s fields (nothing is saved).
#[derive(Debug, Clone, PartialEq)]
pub struct BlazeData {
    /// `allowedHeightOffset`.
    pub allowed_height_offset: f32,
    /// `nextHeightOffsetChangeTick`.
    pub next_height_offset_change_tick: i32,
}

impl Default for BlazeData {
    fn default() -> Self {
        Self {
            allowed_height_offset: 0.5,
            next_height_offset_change_tick: 0,
        }
    }
}

impl BlazeData {
    /// `readAdditionalSaveData`'s species part (none).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// The blaze's fields of a mob.
pub fn data_mut(mob: &mut Mob) -> Option<&mut BlazeData> {
    match &mut mob.species {
        super::super::species::Species::Blaze(data) => Some(data),
        _ => None,
    }
}

/// `Blaze.setCharged(value)`: the synched flag byte's bit 0.
pub(crate) fn set_charged(world: &mut dyn BlockWorld, id: i32, charged: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let Some(slot) = index(entity.base.type_id, "DATA_FLAGS_ID") else {
        return;
    };
    entity
        .base
        .data
        .set(slot, DataValue::Byte(u8::from(charged)));
}

/// `Blaze.isCharged`, which is also its `isOnFire`: the flag byte's bit 0.
pub(crate) fn is_charged(entity: &crate::entity::Entity) -> bool {
    index(entity.base.type_id, "DATA_FLAGS_ID")
        .and_then(|slot| entity.base.data.get(slot))
        .is_some_and(|value| matches!(value, DataValue::Byte(flags) if flags & 1 != 0))
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// `registerGoals` and the constructor's maluses (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let goals = &mut ai.goals;
    goals.add(4, GoalKind::Blaze(BlazeGoal::Attack(BlazeAttack::NEW)));
    goals.add(
        5,
        GoalKind::Blaze(BlazeGoal::MoveTowardsRestriction(
            super::guardian::MoveTowardsRestriction::NEW,
        )),
    );
    let mut stroll = RandomStrollGoal::water_avoiding(1.0);
    stroll.probability = 0.0;
    goals.add(7, GoalKind::RandomStroll(stroll));
    goals.add(
        8,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    ai.targets.add(
        1,
        GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new()).alert_others(Vec::new())),
    );
    ai.targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Player,
            true,
        )),
    );
    ai.navigation.set_malus(PathType::Water, -1.0);
    ai.navigation.set_malus(PathType::Lava, 8.0);
    ai.navigation.set_malus(PathType::FireInNeighbor, 0.0);
    ai.navigation.set_malus(PathType::Fire, 0.0);
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: the generic finalize.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    fin.generic(group);
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &BlazeData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// `Monster.checkAnyLightMonsterSpawnRules`: a spawner, or a valid spawn floor below (the
/// fortress and the basalt deltas decide where it spawns).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = l;
    mob_spawn_floor(world, type_id, reason, pos)
}

/// `Mob.checkMobSpawnRules`: a spawner, or `isValidSpawn` of the block below.
pub(crate) fn mob_spawn_floor(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    use crate::hooks::SpawnReason;
    if matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner) {
        return true;
    }
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    super::zombie::valid_spawn_floor(world.state(below), type_id)
}

/// `customServerAiStep`: the height offset and the climb towards a target above it.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the shared hook signature; a brainless mob has none"
)]
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, _brain: Option<&mut Brain>) {
    let redraw = data_mut(cx.mob.mob_mut()).is_some_and(|data| {
        data.next_height_offset_change_tick -= 1;
        data.next_height_offset_change_tick <= 0
    });
    if redraw {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let offset = cx.mob.e().triangle(0.5, 6.891) as f32;
        if let Some(data) = data_mut(cx.mob.mob_mut()) {
            data.next_height_offset_change_tick = 100;
            data.allowed_height_offset = offset;
        }
    }
    let Some(target) = cx.mob.target() else {
        return;
    };
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    let offset = data_mut(cx.mob.mob_mut()).map_or(0.5, |data| data.allowed_height_offset);
    if facts.eye_pos.y > cx.mob.eye_pos().y + f64::from(offset)
        && crate::entity::ai::targeting::can_attack(cx.mob, &facts)
    {
        let base = cx.mob.base_mut();
        let rise = f64::from(0.3_f32);
        base.motion.y += (rise - base.motion.y) * rise;
        base.needs_sync = true;
    }
}

/// `Blaze.aiStep` before `LivingEntity.aiStep`: a fall is damped to 0.6.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let base = cx.base_mut();
    if !base.on_ground && base.motion.y < 0.0 {
        base.motion.y *= 0.6;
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

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` before the living one: `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    let sound = super::super::sounds::sound_id;
    MobSoundSet {
        ambient: sound("minecraft:entity.blaze.ambient"),
        hurt: sound("minecraft:entity.blaze.hurt"),
        death: sound("minecraft:entity.blaze.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: `xpReward` 10 plus the worn items (a monster's 5 is the shared
/// base).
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

/// The species' own move control: whether it ran instead of the default one.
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

/// Whether the kind replaces the ground `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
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
    super::enderman::hurt_by_water(cx);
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

/// The blaze's goals.
#[derive(Debug, Clone, PartialEq)]
pub enum BlazeGoal {
    /// `BlazeAttackGoal`.
    Attack(BlazeAttack),
    /// `MoveTowardsRestrictionGoal` (speed 1).
    MoveTowardsRestriction(super::guardian::MoveTowardsRestriction),
}

impl BlazeGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::Attack(BlazeAttack::NEW),
        Self::MoveTowardsRestriction(super::guardian::MoveTowardsRestriction::NEW),
    ];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Attack(_) => MOVE | LOOK,
            Self::MoveTowardsRestriction(_) => MOVE,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Attack(_) => "BlazeAttackGoal",
            Self::MoveTowardsRestriction(_) => "MoveTowardsRestrictionGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack(_) => BlazeAttack::can_use(cx),
            Self::MoveTowardsRestriction(goal) => {
                matches!(
                    cx.mob.mob().species,
                    super::super::species::Species::Blaze(_)
                ) && goal.can_use(cx)
            }
        }
    }

    /// `canContinueToUse` (the attack's default is `canUse`; the walk home until its path ends).
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack(_) => BlazeAttack::can_use(cx),
            Self::MoveTowardsRestriction(_) => !cx.nav.is_done(),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.attack_step = 0,
            Self::MoveTowardsRestriction(goal) => {
                let wanted = goal.wanted;
                cx.nav
                    .move_to_pos(cx.mob, wanted.x, wanted.y, wanted.z, 1.0);
            }
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Self::Attack(goal) = self {
            set_charged(cx.mob.world, cx.mob.id, false);
            goal.last_seen = 0;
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

/// `BlazeAttackGoal`'s state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlazeAttack {
    /// `attackStep`.
    pub attack_step: i32,
    /// `attackTime`.
    pub attack_time: i32,
    /// `lastSeen`.
    pub last_seen: i32,
}

/// One tick's sighting of the quarry: its facts, whether it was seen, the
/// squared gap between the feet, and the follow reach.
struct AttackSighting {
    quarry: EntityRef,
    quarry_facts: crate::entity::ai::LivingFacts,
    sight_flag: bool,
    gap_sqr: f64,
    reach_limit: f64,
}

/// The range band a sighting falls in.
enum AttackRangeBand {
    MeleeBand,
    ShootingBand,
    ChaseBand,
    BeyondUse,
}

/// Close range first, then shooting range (seen and within the squared reach),
/// then chasing a recently seen quarry, then nothing.
fn classify_attack_band(attack: &BlazeAttack, sighting: &AttackSighting) -> AttackRangeBand {
    if sighting.gap_sqr < 4.0 {
        AttackRangeBand::MeleeBand
    } else if sighting.gap_sqr < sighting.reach_limit * sighting.reach_limit && sighting.sight_flag
    {
        AttackRangeBand::ShootingBand
    } else if attack.last_seen < 5 {
        AttackRangeBand::ChaseBand
    } else {
        AttackRangeBand::BeyondUse
    }
}

impl BlazeAttack {
    /// A fresh goal.
    pub const NEW: Self = Self {
        attack_step: 0,
        attack_time: 0,
        last_seen: 0,
    };

    /// `canUse`: a living target the blaze can attack (a blaze only).
    fn can_use(cx: &mut AiCx<'_, '_>) -> bool {
        if !matches!(
            cx.mob.mob().species,
            super::super::species::Species::Blaze(_)
        ) {
            return false;
        }
        let Some(target) = cx.mob.target() else {
            return false;
        };
        cx.mob.living(target).is_some_and(|facts| {
            facts.alive && crate::entity::ai::targeting::can_attack(cx.mob, &facts)
        })
    }

    /// The attack cycle for one tick.
    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.advance_attack_cycle(cx);
    }

    /// Refresh the sighting of the current quarry: whether it is seen (which
    /// resets or advances the last-seen count), how far away its feet are, and
    /// how far this blaze could follow it. Nothing to refresh without a quarry.
    fn refresh_last_sighting(&mut self, cx: &mut AiCx<'_, '_>) -> Option<AttackSighting> {
        let quarry = cx.mob.target()?;
        let quarry_facts = cx.mob.living(quarry)?;
        let sight_flag = cx.sensing.has_line_of_sight(cx.mob, quarry);
        if sight_flag {
            self.last_seen = 0;
        } else {
            self.last_seen += 1;
        }
        let caster_ground = cx.mob.base().pos;
        Some(AttackSighting {
            quarry,
            quarry_facts,
            sight_flag,
            gap_sqr: crate::entity::ai::goal::target::dist_sqr(caster_ground, quarry_facts.pos),
            reach_limit: cx.mob.attribute("minecraft:follow_range"),
        })
    }

    /// One attack cycle: the timer counts down first, even with no quarry to
    /// aim at, then the sighting decides the band and the band acts.
    fn advance_attack_cycle(&mut self, cx: &mut AiCx<'_, '_>) {
        self.attack_time -= 1;
        let Some(sighting) = self.refresh_last_sighting(cx) else {
            return;
        };
        match classify_attack_band(self, &sighting) {
            AttackRangeBand::MeleeBand => self.melee_band_step(cx, &sighting),
            AttackRangeBand::ShootingBand => self.shooting_band_step(cx, &sighting),
            AttackRangeBand::ChaseBand => {
                let quarry_ground = sighting.quarry_facts.pos;
                cx.moves.set_wanted_position(
                    quarry_ground.x,
                    quarry_ground.y,
                    quarry_ground.z,
                    1.0,
                );
            }
            AttackRangeBand::BeyondUse => {}
        }
    }

    /// Close range (squared gap below four): unseen, nothing happens at all;
    /// seen, a ready timer resets to twenty before its hurt lands, and the
    /// blaze walks at its quarry either way.
    fn melee_band_step(&mut self, cx: &mut AiCx<'_, '_>, sighting: &AttackSighting) {
        if sighting.sight_flag {
            if self.attack_time <= 0 {
                self.attack_time = 20;
                crate::entity::mob::attack::do_hurt_target(cx.mob, sighting.quarry);
            }
            let quarry_ground = sighting.quarry_facts.pos;
            cx.moves
                .set_wanted_position(quarry_ground.x, quarry_ground.y, quarry_ground.z, 1.0);
        }
    }

    /// Mid range, in sight and within reach: advance the charge steps when the
    /// timer is ready (step one charges, steps two to four pause briefly, the
    /// step after that rests and releases the charge), shooting after step one,
    /// and watch the quarry throughout.
    fn shooting_band_step(&mut self, cx: &mut AiCx<'_, '_>, sighting: &AttackSighting) {
        let caster_ground = cx.mob.base().pos;
        let caster_height = f64::from(cx.mob.base().height);
        let quarry_height =
            sighting.quarry_facts.bounding_box[4] - sighting.quarry_facts.bounding_box[1];
        let quarry_ground = sighting.quarry_facts.pos;
        let centre_offset = (
            quarry_ground.x - caster_ground.x,
            (quarry_ground.y + quarry_height * 0.5) - (caster_ground.y + caster_height * 0.5),
            quarry_ground.z - caster_ground.z,
        );
        if self.attack_time <= 0 {
            self.attack_step += 1;
            match self.attack_step {
                1 => {
                    self.attack_time = 60;
                    set_charged(cx.mob.world, cx.mob.id, true);
                }
                2..=4 => {
                    self.attack_time = 6;
                }
                _ => {
                    self.attack_time = 100;
                    self.attack_step = 0;
                    set_charged(cx.mob.world, cx.mob.id, false);
                }
            }
            if self.attack_step > 1 {
                Self::shoot(cx, sighting.gap_sqr, centre_offset);
            }
        }
        cx.look
            .set_look_at_entity(cx.mob, sighting.quarry, 10.0, 10.0);
    }

    /// One small fireball: the level event 1018 (unless silent), the spread, the fireball at
    /// the blaze's x and z, half a block over its middle.
    fn shoot(cx: &mut AiCx<'_, '_>, distance: f64, (xd, yd, zd): (f64, f64, f64)) {
        let spread = distance.sqrt().sqrt() * 0.5;
        if !cx.mob.base().silent {
            let block = cx.mob.base().block_pos();
            cx.mob.world.context().events.entities.push(
                crate::entity::events::EntityEvent::LevelEvent {
                    event: 1018,
                    pos: block,
                    data: 0,
                },
            );
        }
        let x = cx.mob.e().triangle(xd, 2.297 * spread);
        let z = cx.mob.e().triangle(zd, 2.297 * spread);
        let pos = cx.mob.base().pos;
        let height = f64::from(cx.mob.base().height);
        let at = Vec3::new(pos.x, pos.y + height * 0.5 + 0.5, pos.z);
        crate::entity::projectile::hurting::launch_from_mob(
            cx.mob,
            "minecraft:small_fireball",
            at,
            Vec3::new(x, yd, z),
            1,
        );
    }
}

#[cfg(test)]
#[path = "nf_tests.rs"]
mod nf_tests;
