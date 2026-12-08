//! `minecraft:evoker` (M11c1 IS): a `SpellcasterIllager` ([`super::spellcaster`]) with three
//! spells.
//!
//! **Goals** (insertion order, priority): float 0, the casting goal 1, avoid players 8 blocks
//! (0.6, 1.0) 2, avoid creakings the same 3, summon vexes 4, fangs 5, wololo 6, stroll 0.6 at
//! 8, look at players within 3 (probability 1.0) 9, look at mobs within 8 at 10; targets: hurt
//! by raiders (alerting its kind) 1, players 2 (must see, memory 300), villagers 3 (memory
//! 300), iron golems 3. The raider and patrol goals of `PatrollingMonster` and `Raider` belong
//! to the illager package and are not registered here.
//!
//! **Fangs** (cast 40, interval 100): the minimum and maximum y are the lower of the target's
//! and the evoker's feet and the higher plus 1. Within 3 blocks (squared distance below 9) two
//! rings, five fangs at 1.5 blocks from the angle towards the target in steps of 0.4 pi with
//! delay 0, then eight at 2.5 blocks from the angle plus 2 pi over 5 in steps of a eighth turn
//! with delay 3; farther, a line of 16 fangs from 1.25 blocks in steps of 1.25 along the angle
//! with delay by index. Each fang stands on the first sturdy floor from the maximum y down to
//! one block below the minimum, at that block's collision height; none without one.
//!
//! **Vexes** (cast 100, interval 340): wanted when `E.nextInt(8) + 1` is above the vexes
//! within 16 blocks. Three vexes, each at the evoker's block offset by `-2 + E.nextInt(5)` in
//! x and z and 1 up, finalized as a summon, owned by the evoker, bound to that block, with a
//! limited life of `20 * (30 + E.nextInt(90))` ticks, added with the reason `SPELL`.
//!
//! **Wololo** (warmup 40, cast 60, interval 140): without a target, no spell, and
//! `mob_griefing`: one of the blue sheep within 16 blocks (4 vertically, in sight) picked by
//! `E.nextInt(n)` is dyed red when the warmup ends, if it still lives.
//!
//! **`finalizeSpawn`**: `CanJoinRaid` unless natural, the patrol leader roll `L.nextFloat() <
//! 0.06` (not drawn for a patrol spawn; a leader is left to the patrol package), then the mob
//! part. It also carries `SpellTicks` and the raider fields.
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::{RaiderData, Species};
use super::super::{Mob, MobCtx};
use super::spellcaster::{SpellData, SpellcasterGoal, UseSpell};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::{AvoidEntityGoal, FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector, inflate,
};
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Evoker`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EvokerData {
    /// The `PatrollingMonster` and `Raider` fields.
    pub raider: RaiderData,
    /// The `SpellcasterIllager` fields.
    pub spell: SpellData,
    /// `wololoTarget`: the sheep the wololo goal picked (not saved).
    pub wololo_target: Option<i32>,
}

impl EvokerData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.raider.load(nbt);
        self.spell.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        self.raider.save(out);
        self.spell.save(out);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "patrol_target",
    "PatrolLeader",
    "Patrolling",
    "Wave",
    "CanJoinRaid",
    "SpellTicks",
];

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let float = FloatGoal::new(&mut ai.navigation);
    let exact = |name: &str| EntityClass::Exact(crate::entity::types::type_id(name).unwrap_or(-1));
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(1, GoalKind::Spellcaster(SpellcasterGoal::CastingSpell));
    goals.add(
        2,
        GoalKind::AvoidEntity(AvoidEntityGoal::new(EntityClass::Player, 8.0, 0.6, 1.0)),
    );
    goals.add(
        3,
        GoalKind::AvoidEntity(AvoidEntityGoal::new(
            exact("minecraft:creaking"),
            8.0,
            0.6,
            1.0,
        )),
    );
    goals.add(
        4,
        GoalKind::Spellcaster(SpellcasterGoal::EvokerSummonSpell(UseSpell::NEW)),
    );
    goals.add(
        5,
        GoalKind::Spellcaster(SpellcasterGoal::EvokerAttackSpell(UseSpell::NEW)),
    );
    goals.add(
        6,
        GoalKind::Spellcaster(SpellcasterGoal::EvokerWololoSpell(UseSpell::NEW)),
    );
    goals.add(8, GoalKind::RandomStroll(RandomStrollGoal::new(0.6)));
    goals.add(
        9,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::with(EntityClass::Player, 3.0, 1.0, false)),
    );
    goals.add(
        10,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Mob, 8.0)),
    );
    illager_targets(ai, true);
}

/// The targets `Evoker` and `Illusioner` share: hurt by raiders (alerting its kind), players
/// (must see, memory 300), villagers (memory 300) and iron golems (the illusioner's has the
/// memory 300 too, the evoker's the default 60).
pub fn illager_targets(ai: &mut MobAi, evoker: bool) {
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::HurtByTarget(
            HurtByTargetGoal::new(vec![EntityClass::Raider]).alert_others(Vec::new()),
        ),
    );
    let mut players = NearestAttackableTargetGoal::simple(EntityClass::Player, true);
    players.base.unseen_memory_ticks = 300;
    targets.add(2, GoalKind::NearestAttackableTarget(players));
    let mut villagers = NearestAttackableTargetGoal::new(
        EntityClass::AbstractVillager,
        10,
        false,
        false,
        TargetSelector::None,
    );
    villagers.base.unseen_memory_ticks = 300;
    targets.add(3, GoalKind::NearestAttackableTarget(villagers));
    let mut golems = NearestAttackableTargetGoal::new(
        EntityClass::IronGolem,
        10,
        false,
        false,
        TargetSelector::None,
    );
    if !evoker {
        golems.base.unseen_memory_ticks = 300;
    }
    targets.add(3, GoalKind::NearestAttackableTarget(golems));
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `Raider.finalizeSpawn` (`CanJoinRaid` unless natural) then `PatrollingMonster`'s leader
/// roll, not drawn for a patrol spawn (a leader's banner is the patrol package's).
pub(crate) fn raider_finalize(fin: &mut Finalize<'_, '_>) {
    let natural = fin.reason == crate::hooks::SpawnReason::Natural;
    let patrol = fin.reason == crate::hooks::SpawnReason::Patrol;
    if let Some(raider) = fin.mob.species.raider_mut() {
        raider.can_join_raid = !natural;
        if patrol {
            raider.patrolling = true;
        }
    }
    if !patrol {
        let _leader_roll = fin.l().next_float() < 0.06;
    }
}

/// `finalizeSpawn` (see the module documentation).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (group, pos, yaw);
    raider_finalize(fin);
    fin.mob_part();
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &EvokerData, synched: &mut SynchedData) {
    super::spellcaster::sync_spell(type_id, &data.spell, synched);
}

/// The type's spawn rule: `Monster.checkMonsterSpawnRules`.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
}

/// `customServerAiStep`.
#[allow(clippy::needless_pass_by_value, reason = "the shared hook's signature")]
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, _brain: Option<&mut Brain>) {
    super::spellcaster::count_down(cx.mob);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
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
    MobSoundSet {
        ambient: sound_id("minecraft:entity.evoker.ambient"),
        hurt: sound_id("minecraft:entity.evoker.hurt"),
        death: sound_id("minecraft:entity.evoker.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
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

/// `canAttack(target)`: `AbstractIllager`'s.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    super::illager::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit` until the kind has its own.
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

// =============================================================================================
// The spells
// =============================================================================================

/// The sheep of the wololo goal, if any.
pub fn wololo_target(cx: &MobCtx<'_>) -> Option<EntityRef> {
    match &cx.mob().species {
        Species::Evoker(data) => data.wololo_target.map(EntityRef::Stored),
        _ => None,
    }
}

/// `setWololoTarget`.
pub fn set_wololo_target(cx: &mut MobCtx<'_>, target: Option<i32>) {
    if let Species::Evoker(data) = &mut cx.mob_mut().species {
        data.wololo_target = target;
    }
}

/// `EvokerSummonSpellGoal.canUse` after the base: `E.nextInt(8) + 1` above the vexes within 16
/// blocks (in a box inflated by 16).
pub fn summon_wanted(cx: &mut AiCx<'_, '_>) -> bool {
    let Some(vex) = crate::entity::types::type_id("minecraft:vex") else {
        return false;
    };
    let area = inflate(cx.mob.base().bounding_box(), 16.0, 16.0, 16.0);
    let candidates = cx.mob.living_in_of(
        &area,
        &|type_id, player| !player && type_id == vex,
        &mut |_| true,
    );
    let conditions = TargetingConditions::non_combat()
        .range(16.0)
        .ignore_line_of_sight()
        .ignore_invisibility_testing();
    let mut vexes = 0;
    for facts in &candidates {
        if conditions.test(cx.mob, Some(&mut *cx.sensing), facts) {
            vexes += 1;
        }
    }
    cx.mob.e().next_int(8) + 1 > vexes
}

/// The wool colour of the stored sheep `id`.
fn sheep_color(world: &dyn crate::world::BlockWorld, id: i32) -> Option<u8> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Sheep(sheep) => Some(sheep.color),
            _ => None,
        },
        _ => None,
    }
}

/// `DyeColor.BLUE`.
const BLUE: u8 = 11;
/// `DyeColor.RED`.
const RED: u8 = 14;

/// `EvokerWololoSpellGoal.canUse` after the cheap checks: the blue sheep within 16 blocks
/// (4 vertically) in sight; one is picked with `E.nextInt(n)` and remembered.
pub fn pick_wololo_target(cx: &mut AiCx<'_, '_>) -> bool {
    let Some(sheep) = crate::entity::types::type_id("minecraft:sheep") else {
        return false;
    };
    let area = inflate(cx.mob.base().bounding_box(), 16.0, 4.0, 16.0);
    let candidates = {
        let mob: &MobCtx<'_> = &*cx.mob;
        mob.living_in_of(
            &area,
            &|type_id, player| !player && type_id == sheep,
            &mut |facts| match facts.entity {
                EntityRef::Stored(id) => sheep_color(&*mob.world, id) == Some(BLUE),
                EntityRef::Player(_) => false,
            },
        )
    };
    let conditions = TargetingConditions::non_combat().range(16.0);
    let mut sheep_ids = Vec::new();
    for facts in &candidates {
        if conditions.test(cx.mob, Some(&mut *cx.sensing), facts)
            && let EntityRef::Stored(id) = facts.entity
        {
            sheep_ids.push(id);
        }
    }
    if sheep_ids.is_empty() {
        return false;
    }
    let bound = i32::try_from(sheep_ids.len()).unwrap_or(1);
    let pick = usize::try_from(cx.mob.e().next_int(bound)).unwrap_or(0);
    set_wololo_target(cx.mob, sheep_ids.get(pick).copied());
    true
}

/// `EvokerWololoSpellGoal.performSpellCasting`: the sheep, if it lives, turns red.
pub fn cast_wololo(cx: &mut AiCx<'_, '_>) {
    let Some(EntityRef::Stored(id)) = wololo_target(cx.mob) else {
        return;
    };
    let Some(entity) = cx.mob.world.context().entities.get_mut(id) else {
        return;
    };
    if !entity.base.is_alive() {
        return;
    }
    let type_id = entity.base.type_id;
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let Species::Sheep(sheep) = &mut mob.species
    {
        sheep.color = RED;
        let data = *sheep;
        super::sheep::sync_wool(type_id, data, &mut entity.base.data);
    }
}

/// `Math.PI` as a float.
const PI: f32 = std::f32::consts::PI;

/// `EvokerAttackSpellGoal.performSpellCasting` (see the module documentation).
pub fn cast_fangs(cx: &mut AiCx<'_, '_>) {
    let Some(target) = cx.mob.target() else {
        return;
    };
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    let pos = cx.mob.base().pos;
    let min_y = facts.pos.y.min(pos.y);
    let max_y = facts.pos.y.max(pos.y) + 1.0;
    #[allow(clippy::cast_possible_truncation, reason = "`(float) Mth.atan2`")]
    let toward = crate::util::mth::atan2(facts.pos.z - pos.z, facts.pos.x - pos.x) as f32;
    let (dx, dy, dz) = (
        pos.x - facts.pos.x,
        pos.y - facts.pos.y,
        pos.z - facts.pos.z,
    );
    let owner = cx.mob.base().uuid;
    let world = &mut *cx.mob.world;
    let cos = |angle: f32| f64::from(crate::entity::item::mth_cos(angle));
    let sin = |angle: f32| f64::from(crate::entity::item::mth_sin(angle));
    if dx * dx + dy * dy + dz * dz < 9.0 {
        for i in 0..5_i16 {
            let angle = toward + f32::from(i) * PI * 0.4;
            create_fangs(
                world,
                owner,
                (pos.x + cos(angle) * 1.5, pos.z + sin(angle) * 1.5),
                (min_y, max_y),
                angle,
                0,
            );
        }
        #[allow(
            clippy::cast_possible_truncation,
            reason = "`(float) (Math.PI * 2.0 / 5.0)`"
        )]
        let fifth = (std::f64::consts::PI * 2.0 / 5.0) as f32;
        for i in 0..8_i16 {
            let angle = toward + f32::from(i) * PI * 2.0 / 8.0 + fifth;
            create_fangs(
                world,
                owner,
                (pos.x + cos(angle) * 2.5, pos.z + sin(angle) * 2.5),
                (min_y, max_y),
                angle,
                3,
            );
        }
    } else {
        for i in 0..16_i16 {
            let reach = 1.25 * f64::from(i + 1);
            create_fangs(
                world,
                owner,
                (pos.x + cos(toward) * reach, pos.z + sin(toward) * reach),
                (min_y, max_y),
                toward,
                i32::from(i),
            );
        }
    }
}

/// `createSpellEntity`: the fangs on the first sturdy floor from `max_y` down to one block
/// below `min_y`, at the collision height of the block they stand in.
fn create_fangs(
    world: &mut dyn crate::world::BlockWorld,
    owner: u128,
    (x, z): (f64, f64),
    (min_y, max_y): (f64, f64),
    angle: f32,
    delay: i32,
) {
    use plank_data::physics::SupportType;
    use plank_data::shapes::Face;
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
    let floor = |value: f64| value.floor() as i32;
    let mut pos = BlockPos::new(floor(x), floor(max_y), floor(z));
    let mut top = 0.0_f64;
    let mut found = false;
    loop {
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        if crate::blocks::support::is_face_sturdy_at(&*world, below, Face::Up, SupportType::Full) {
            let state = world.state(pos);
            if !crate::blocks::families::state::is_air(state) {
                let shape = crate::blocks::support::collision_shape(state);
                if !shape.is_empty() {
                    top = shape.iter().map(|b| b[4]).fold(f64::MIN, f64::max);
                }
            }
            found = true;
            break;
        }
        pos = below;
        if pos.y < floor(min_y) - 1 {
            break;
        }
    }
    if found {
        crate::entity::fangs::spawn(
            world,
            Vec3::new(x, f64::from(pos.y) + top, z),
            angle,
            delay,
            Some(owner),
        );
    }
}

/// `EvokerSummonSpellGoal.performSpellCasting` (see the module documentation).
pub fn cast_summon(cx: &mut AiCx<'_, '_>) {
    let Some(vex_type) = crate::entity::types::type_id("minecraft:vex") else {
        return;
    };
    let owner = cx.mob.base().uuid;
    for _ in 0..3 {
        let block = cx.mob.base().block_pos();
        let dx = -2 + cx.mob.e().next_int(5);
        let dz = -2 + cx.mob.e().next_int(5);
        let pos = BlockPos::new(block.x + dx, block.y + 1, block.z + dz);
        let at = Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        );
        let mut vex = super::super::spawn::create(&mut *cx.mob.world, vex_type, at);
        vex.base.yaw = 0.0;
        vex.base.pitch = 0.0;
        super::super::spawn::finalize_spawn(
            &mut *cx.mob.world,
            &mut vex,
            crate::hooks::SpawnReason::Spell,
            &mut SpawnGroupData::default(),
        );
        let life = 20 * (30 + cx.mob.e().next_int(90));
        if let EntityKind::Mob(mob) = &mut vex.kind
            && let Species::Vex(data) = &mut mob.species
        {
            data.owner = Some(owner);
            data.bound_origin = Some(pos);
            data.limited_life = Some(life);
        }
        super::super::spawn::add_mob(&mut *cx.mob.world, vex, crate::hooks::SpawnReason::Spell);
    }
}
