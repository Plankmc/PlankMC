//! `minecraft:wither` (M11c2 WS): the three-headed boss.
//!
//! **Goals** (insertion order): [`WitherGoal::DoNothing`] 0 (MOVE, JUMP, LOOK: only while
//! charging), `RangedAttackGoal` 2 (speed 1, 40 ticks, radius 20), [`WitherGoal::RandomFly`] 5
//! (MOVE: `WaterAvoidingRandomFlyingGoal`), look at players within 8 (6), random look around
//! (7); targets: hurt by 1, the nearest living entity that is not a wither friend (2, every
//! 10 ticks, no sight or reach test).
//!
//! **Charge-up** ([`custom_server_ai_step`], invulnerable ticks above 0): no head updates; the
//! boss bar shows `1 - (invul - 1) / 220`, the ticks count down, at 0 an explosion (power 7, no
//! fire, the mob block interaction, the source the wither) and level event 1023 unless silent,
//! and every tenth tick heals 10. [`make_invulnerable`] starts it (220 ticks, health a third,
//! progress 0). Nothing but `#bypasses_invulnerability` hurts it meanwhile.
//!
//! **Heads** (after the charge): the two side heads update every `10 + E.nextInt(10)` ticks;
//! on NORMAL and HARD after 15 idle updates they shoot a random point around the wither
//! (three `Mth.nextDouble` draws, a dangerous skull). A head with a target entity within 30
//! blocks, attackable and in sight, shoots it and waits `40 + E.nextInt(20)`; an empty head
//! target searches the living entities of its box inflated (20, 8, 20) and picks
//! `E.nextInt(size)`. The centre head follows the mob's target; `RangedAttackGoal` shoots it
//! (blue with a `E.nextFloat() < 0.001` roll).
//!
//! **Movement** ([`pre_ai_step`]): the vertical motion is damped to 0.6 while it falls; with
//! the centre head's target it rises towards it (0.3 easing) when below it (or below it plus
//! five while not half dead) and leans towards it horizontally beyond 3 blocks; the yaw faces
//! the horizontal motion beyond 0.05 squared. [`move_control_tick`] is `FlyingMoveControl`
//! (max turn 10, no hover in place): it pushes the motion along the wanted direction by the
//! flying speed and sets the mob's gravity off while it moves.
//!
//! **Hurt** ([`before_hurt`]): refused when charging (without the bypass tag), for damage of
//! `#wither_immune_to`, from a wither, by arrows and wind charges at half health or less, or
//! from a wither friend. Any other hurt arms a 20-tick block-breaking timer (the box's blocks
//! outside `#wither_immune` are destroyed with drops; level event 1022) and raises the idle
//! head counters by 3. It heals 1 every 20 ticks and the boss bar follows its health.
//!
//! Its boss bar is the record's [`ServerBossEvent`] (purple, progress overlay, darkening the
//! sky): the players within 192 blocks are its viewers, the queued operations leave as
//! [`EntityEvent::BossBar`]. The bar is never saved; `Invul` is.
//!
//! Known differences: the head models' rotations (client render state), the blue skull's
//! explosion resistance cap, the wither rose of a wither kill (a `LivingEntity` rule of another
//! owner), the extended lifetime of the nether star item.
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::control::{JumpControl, MoveControl, MoveOperation};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::ranged::RangedAttackGoal;
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::goal::{Flags, GoalKind, JUMP, LOOK, MOVE, reduced_tick_delay};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::boss_bar::{BossBarColor, BossBarOverlay, ServerBossEvent};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::projectile::ProjectileKind;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `WitherBoss.INVULNERABLE_TICKS`: the charge-up.
pub const INVULNERABLE_TICKS: i32 = 220;
/// The charge-up's explosion power.
pub const CHARGE_EXPLOSION_POWER: f32 = 7.0;
/// The block-breaking delay after a hurt.
pub const DESTROY_BLOCKS_DELAY: i32 = 20;
/// The head offsets from the body (vanilla's `getHeadX`/`getHeadY`/`getHeadZ`).
pub const HEAD_SIDE: f64 = 1.3;
/// The centre head's height.
pub const HEAD_HEIGHT_CENTER: f32 = 3.0;
/// The side heads' height.
pub const HEAD_HEIGHT_SIDE: f32 = 2.2;

/// `WitherBoss`'s fields (the boss event is never saved).
#[derive(Debug, Clone, PartialEq)]
pub struct WitherData {
    /// `getInvulnerableTicks` (`Invul`): the charge-up left.
    pub invulnerable_ticks: i32,
    /// `DATA_TARGET_A`, `DATA_TARGET_B`, `DATA_TARGET_C`: the head targets' entity ids.
    pub head_targets: [i32; 3],
    /// `nextHeadUpdate` of the two side heads.
    pub next_head_update: [i32; 2],
    /// `idleHeadUpdates` of the two side heads.
    pub idle_head_updates: [i32; 2],
    /// `destroyBlocksTick`.
    pub destroy_blocks_tick: i32,
    /// The boss bar, its viewers and its queued operations (`bossEvent`).
    pub boss: ServerBossEvent,
}

impl Default for WitherData {
    fn default() -> Self {
        let mut boss = ServerBossEvent::new(
            0,
            wither_name(),
            BossBarColor::Purple,
            BossBarOverlay::Progress,
        );
        boss.set_darken_screen(true);
        Self {
            invulnerable_ticks: 0,
            head_targets: [0; 3],
            next_head_update: [0; 2],
            idle_head_updates: [0; 2],
            destroy_blocks_tick: 0,
            boss,
        }
    }
}

/// `WitherBoss.getDisplayName`'s default: the wither's translatable name.
fn wither_name() -> plank_types::TextComponent {
    plank_types::TextComponent::translatable("entity.minecraft.wither", Vec::new())
}

impl WitherData {
    /// `readAdditionalSaveData`'s species part: `Invul`.
    pub fn load(&mut self, nbt: &Compound) {
        self.invulnerable_ticks = nbt.int("Invul").unwrap_or(0);
    }

    /// `addAdditionalSaveData`'s species part: `Invul`, always written.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Invul", self.invulnerable_ticks);
    }
}

/// The wither's fields of a mob.
pub fn data(mob: &Mob) -> Option<&WitherData> {
    match &mob.species {
        super::super::species::Species::Wither(data) => Some(data),
        _ => None,
    }
}

/// The wither's fields of a mob, mutable.
pub fn data_mut(mob: &mut Mob) -> Option<&mut WitherData> {
    match &mut mob.species {
        super::super::species::Species::Wither(data) => Some(data),
        _ => None,
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &["Invul"];

/// The head target's synched data keys, by head index.
const HEAD_TARGET_KEYS: [&str; 3] = ["DATA_TARGET_A", "DATA_TARGET_B", "DATA_TARGET_C"];

/// Writes the record's fields into its synched data (`defineSynchedData`'s values and the
/// loaded ones).
pub fn sync_data(type_id: i32, data: &WitherData, synched: &mut SynchedData) {
    for (head, key) in HEAD_TARGET_KEYS.iter().enumerate() {
        if let Some(slot) = index(type_id, key) {
            synched.set(slot, DataValue::Int(data.head_targets[head]));
        }
    }
    if let Some(slot) = index(type_id, "DATA_ID_INV") {
        synched.set(slot, DataValue::Int(data.invulnerable_ticks));
    }
}

/// `setInvulnerableTicks`: the field and the synched `DATA_ID_INV`.
pub fn set_invulnerable_ticks(world: &mut dyn BlockWorld, id: i32, ticks: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = data_mut(mob)
    {
        data.invulnerable_ticks = ticks;
    }
    if let Some(slot) = index(type_id, "DATA_ID_INV") {
        entity.base.data.set(slot, DataValue::Int(ticks));
    }
}

/// `setAlternativeTarget(head, entityId)`: the field and the synched value.
pub fn set_alternative_target(world: &mut dyn BlockWorld, id: i32, head: usize, entity_id: i32) {
    if head >= HEAD_TARGET_KEYS.len() {
        return;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = data_mut(mob)
    {
        data.head_targets[head] = entity_id;
    }
    if let Some(slot) = index(type_id, HEAD_TARGET_KEYS[head]) {
        entity.base.data.set(slot, DataValue::Int(entity_id));
    }
}

/// `getAlternativeTarget(head)`.
pub fn alternative_target(mob: &Mob, head: usize) -> i32 {
    data(mob).map_or(0, |data| data.head_targets[head])
}

/// `isPowered`: health at half or below.
pub fn is_powered(mob: &Mob) -> bool {
    mob.living.health <= mob.living.max_health() / 2.0
}

/// `makeInvulnerable`: 220 charge ticks, health a third of the maximum, the bar at 0.
pub fn make_invulnerable(world: &mut dyn BlockWorld, id: i32) {
    set_invulnerable_ticks(world, id, INVULNERABLE_TICKS);
    let Some(max) = world
        .context_ref()
        .entities
        .get(id)
        .and_then(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => Some(mob.living.max_health()),
            _ => None,
        })
    else {
        return;
    };
    crate::entity::mob::living::with_living(world, id, |state, ctx| {
        crate::living::damage::set_health(state, ctx, max / 3.0);
    });
    set_boss_progress(world, id, 0.0);
}

/// `bossEvent.setProgress(value)`.
fn set_boss_progress(world: &mut dyn BlockWorld, id: i32, progress: f32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = data_mut(mob)
    {
        data.boss.set_progress(progress);
    }
}

/// `registerGoals`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    ai.goals.add(0, GoalKind::Wither(WitherGoal::DoNothing));
    ai.goals.add(
        2,
        GoalKind::RangedAttack(RangedAttackGoal::new(1.0, 40, 20.0)),
    );
    ai.goals.add(
        5,
        GoalKind::Wither(WitherGoal::RandomFly(WitherRandomFly::NEW)),
    );
    ai.goals.add(
        6,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    ai.goals.add(
        7,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    ai.targets
        .add(1, GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new())));
    ai.targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Living,
            0,
            false,
            false,
            TargetSelector::NotWitherFriends,
        )),
    );
}

/// The constructor's species draws after the goals: the boss bar's insecure UUID (two longs,
/// dropped: the bar takes the mob's own UUID when it first shows, which is unique too).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = ai;
    let _ = crate::util::uuid::insecure_uuid(e);
}

/// `finalizeSpawn`: the generic finalize (the follow range's bonus).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    fin.generic(group);
}

/// `checkSpawnRules`: the wither's registered `Monster::checkMonsterSpawnRules`.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
}

/// `customServerAiStep`: the charge-up, else the heads, the block breaking, the heals and the
/// boss bar progress; then the bar's viewers and operations.
pub fn custom_server_ai_step(
    cx: &mut AiCx<'_, '_>,
    _brain: Option<&mut crate::entity::ai::brain::Brain>,
) {
    // `WitherBoss.checkDespawn` keeps `noActionTime` at 0.
    cx.mob.mob_mut().mob.body.no_action_time = 0;
    ensure_boss_id(cx.mob.world, cx.mob.id);
    let invul = data(cx.mob.mob()).map_or(0, |data| data.invulnerable_ticks);
    let tick_count = cx.mob.base().tick_count;
    if invul > 0 {
        let new_count = invul - 1;
        #[allow(clippy::cast_precision_loss, reason = "small tick counts")]
        let progress = 1.0 - new_count as f32 / INVULNERABLE_TICKS as f32;
        set_boss_progress(cx.mob.world, cx.mob.id, progress);
        if new_count <= 0 {
            charge_explosion(cx);
            if !cx.mob.base().silent {
                let pos = cx.mob.base().block_pos();
                cx.mob
                    .world
                    .context()
                    .events
                    .entities
                    .push(EntityEvent::LevelEvent {
                        event: 1023,
                        pos,
                        data: 0,
                    });
            }
        }
        set_invulnerable_ticks(cx.mob.world, cx.mob.id, new_count);
        if tick_count % 10 == 0 {
            heal(cx, 10.0);
        }
    } else {
        head_updates(cx);
        let target = cx.mob.mob().mob.target.map_or(0, EntityRef::id);
        set_alternative_target(cx.mob.world, cx.mob.id, 0, target);
        destroy_blocks(cx);
        if tick_count % 20 == 0 {
            heal(cx, 1.0);
        }
        let mob = cx.mob.mob();
        let progress = if mob.living.max_health() > 0.0 {
            mob.living.health / mob.living.max_health()
        } else {
            0.0
        };
        set_boss_progress(cx.mob.world, cx.mob.id, progress);
    }
    boss_players(cx.mob.world, cx.mob.id);
    drain_boss_events(cx.mob.world, cx.mob.id);
}

/// The first tick of a wither gives its bar the mob's UUID (the constructor's insecure one is
/// dropped; the mob's is unique).
fn ensure_boss_id(world: &mut dyn BlockWorld, id: i32) {
    let Some(uuid) = world
        .context_ref()
        .entities
        .get(id)
        .map(|entity| entity.base.uuid)
    else {
        return;
    };
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = data_mut(mob)
        && data.boss.id() == 0
    {
        let mut boss = ServerBossEvent::new(
            uuid,
            wither_name(),
            BossBarColor::Purple,
            BossBarOverlay::Progress,
        );
        boss.set_darken_screen(true);
        data.boss = boss;
    }
}

/// `heal(amount)` through the living state.
fn heal(cx: &mut AiCx<'_, '_>, amount: f32) {
    crate::entity::mob::living::with_living(cx.mob.world, cx.mob.id, |state, ctx| {
        crate::living::damage::heal(state, ctx, amount);
    });
}

/// `level.explode(this, x, eyeY, z, 7, false, MOB)` of the charge-up.
fn charge_explosion(cx: &mut AiCx<'_, '_>) {
    let (pos, eye) = (cx.mob.base().pos, cx.mob.eye_pos().y);
    let rules = cx.mob.world.context_ref().rules;
    let id = cx.mob.id;
    crate::world::explosion::explode(
        cx.mob.world,
        crate::world::explosion::ExplosionParams {
            center: Vec3::new(pos.x, eye, pos.z),
            radius: CHARGE_EXPLOSION_POWER,
            fire: false,
            interaction: crate::world::explosion::mob_interaction(&rules),
            source: Some(EntityRef::Stored(id)),
            damage_source: Some(DamageSource {
                kind: "minecraft:player_explosion".to_owned(),
                direct: Some(EntityRef::Stored(id)),
                causing: Some(EntityRef::Stored(id)),
                position: None,
            }),
            damage: crate::world::explosion::ExplosionDamage::DEFAULT,
            particles: crate::world::explosion::ExplosionVisuals::DEFAULT,
            sets_impulse: false,
        },
    );
}

/// The side heads' updates (`customServerAiStep`'s loop for i in 1..3).
fn head_updates(cx: &mut AiCx<'_, '_>) {
    let tick_count = cx.mob.base().tick_count;
    let difficulty = cx.mob.environment().difficulty;
    for head in 1..3 {
        let slot = head - 1;
        let next = data(cx.mob.mob()).map_or(0, |data| data.next_head_update[slot]);
        if tick_count < next {
            continue;
        }
        let wait = 10 + cx.mob.e().next_int(10);
        if let Some(data) = data_mut(cx.mob.mob_mut()) {
            data.next_head_update[slot] = tick_count + wait;
        }
        if matches!(difficulty, 2 | 3) {
            let idle = data(cx.mob.mob()).map_or(0, |data| data.idle_head_updates[slot]);
            if let Some(data) = data_mut(cx.mob.mob_mut()) {
                data.idle_head_updates[slot] = idle.wrapping_add(1);
            }
            if idle > 15 {
                let (x, y, z) = {
                    let base = cx.mob.base();
                    (base.pos.x, base.pos.y, base.pos.z)
                };
                let xt = cx.mob.e().next_double_between(x - 10.0, x + 10.0);
                let yt = cx.mob.e().next_double_between(y - 5.0, y + 5.0);
                let zt = cx.mob.e().next_double_between(z - 10.0, z + 10.0);
                launch_skull(cx, head, xt, yt, zt, true);
                if let Some(data) = data_mut(cx.mob.mob_mut()) {
                    data.idle_head_updates[slot] = 0;
                }
            }
        }
        let head_target = alternative_target(cx.mob.mob(), head);
        if head_target > 0 {
            let current = entity_ref(cx.mob, head_target);
            let usable = match current {
                Some(current) if head_target_usable(cx.mob, current) => {
                    let within = cx.mob.living(current).is_some_and(|facts| {
                        crate::entity::ai::goal::target::dist_sqr(cx.mob.base().pos, facts.pos)
                            <= 900.0
                    });
                    (within && cx.sensing.has_line_of_sight(cx.mob, current)).then_some(current)
                }
                _ => None,
            };
            if let Some(current) = usable {
                launch_skull_at(cx, head, current);
                let wait = 40 + cx.mob.e().next_int(20);
                if let Some(data) = data_mut(cx.mob.mob_mut()) {
                    data.next_head_update[slot] = tick_count + wait;
                    data.idle_head_updates[slot] = 0;
                }
            } else {
                set_alternative_target(cx.mob.world, cx.mob.id, head, 0);
            }
        } else {
            let area = crate::entity::ai::goal::target::inflate(
                cx.mob.base().bounding_box(),
                20.0,
                8.0,
                20.0,
            );
            let difficulty = cx.mob.environment().difficulty;
            let candidates: Vec<EntityRef> = cx
                .mob
                .living_in(&area, &mut |facts| {
                    head_scan_accepts(cx.mob, difficulty, facts)
                })
                .into_iter()
                .map(|facts| facts.entity)
                .collect();
            if !candidates.is_empty() {
                let bound = i32::try_from(candidates.len()).unwrap_or(i32::MAX);
                let pick = cx.mob.e().next_int(bound);
                #[allow(clippy::cast_sign_loss, reason = "a non-negative pick")]
                let selected = candidates[pick as usize];
                set_alternative_target(cx.mob.world, cx.mob.id, head, selected.id());
            }
        }
    }
}

/// `TargetingConditions.forCombat().range(20).selector(LIVING_ENTITY_SELECTOR).test` for the
/// head scan: seen by anyone, attackable, not a wither friend, within 20 blocks (the
/// visibility percent shrinks the range).
fn head_scan_accepts(mob: &MobCtx<'_>, difficulty: i32, facts: &LivingFacts) -> bool {
    use crate::entity::ai::targeting;
    if !targeting::can_be_seen_by_anyone(facts)
        || !targeting::can_attack_on(difficulty, facts)
        || crate::entity::mob::tick::type_tagged(facts.type_id, "minecraft:wither_friends")
    {
        return false;
    }
    let visibility = targeting::visibility_percent(mob, facts);
    // `MIN_VISIBILITY_DISTANCE_FOR_INVISIBLE_TARGET` (private in targeting).
    let allowed = (20.0 * visibility).max(2.0);
    let pos = mob.base().pos;
    crate::entity::ai::goal::target::dist_sqr(pos, facts.pos) <= allowed * allowed
}

/// `canAttack(target)` of a head target: a valid living entity the wither may attack.
fn head_target_usable(mob: &MobCtx<'_>, target: EntityRef) -> bool {
    mob.living(target).is_some_and(|facts| {
        mob.valid_target(target)
            && !crate::entity::mob::tick::type_tagged(facts.type_id, "minecraft:wither_friends")
    })
}

/// The [`EntityRef`] of entity id `id`: a player first, then a stored record.
fn entity_ref(mob: &MobCtx<'_>, id: i32) -> Option<EntityRef> {
    if mob.world.players().iter().any(|p| p.entity_id == id) {
        return Some(EntityRef::Player(id));
    }
    mob.world
        .context_ref()
        .entities
        .get(id)
        .map(|_| EntityRef::Stored(id))
}

/// The 20-tick block breaking after a hurt (`destroyBlocksTick`).
fn destroy_blocks(cx: &mut AiCx<'_, '_>) {
    let Some(tick) = data(cx.mob.mob()).map(|data| data.destroy_blocks_tick) else {
        return;
    };
    if tick <= 0 {
        return;
    }
    let next = tick - 1;
    if let Some(data) = data_mut(cx.mob.mob_mut()) {
        data.destroy_blocks_tick = next;
    }
    if next != 0 || !cx.mob.world.context_ref().rules.mob_griefing {
        return;
    }
    let (pos, width, height) = {
        let base = cx.mob.base();
        (base.pos, base.width, base.height)
    };
    let block = BlockPos::new(floored(pos.x), floored(pos.y), floored(pos.z));
    let half = floored(f64::from(width) / 2.0 + 1.0);
    let height_blocks = floored(f64::from(height));
    let mut destroyed = false;
    for z in block.z - half..=block.z + half {
        for y in block.y..=block.y + height_blocks {
            for x in block.x - half..=block.x + half {
                let at = BlockPos::new(x, y, z);
                let state = cx.mob.world.state(at);
                if !can_destroy(state) {
                    continue;
                }
                destroyed = crate::world::destroy_block(
                    cx.mob.world,
                    at,
                    true,
                    Some(cx.mob.id),
                    crate::world::flags::UPDATE_LIMIT,
                ) || destroyed;
            }
        }
    }
    // 26.4 skips the destroy sound for a silent wither; 26.3 always sends it.
    let silent =
        cx.mob.base().silent && plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    if destroyed && !silent {
        let pos = cx.mob.base().block_pos();
        cx.mob
            .world
            .context()
            .events
            .entities
            .push(EntityEvent::LevelEvent {
                event: 1022,
                pos,
                data: 0,
            });
    }
}

/// `Mth.floor` of a coordinate.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
fn floored(value: f64) -> i32 {
    value.floor() as i32
}

/// `WitherBoss.canDestroy(state)`: not air and not wither immune.
pub fn can_destroy(state: u16) -> bool {
    !plank_data::blocks::is_air(state)
        && !crate::blocks::families::state::in_tag(state, "minecraft:wither_immune")
}

/// The players within 192 blocks as the bar's viewers, with the bar's name.
fn boss_players(world: &mut dyn BlockWorld, id: i32) {
    let (pos, name) = {
        let Some(entity) = world.context_ref().entities.get(id) else {
            return;
        };
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            return;
        };
        if data(mob).is_none() {
            return;
        }
        (entity.base.pos, boss_name(&entity.base))
    };
    let in_range: Vec<i32> = world
        .players()
        .iter()
        .filter(|player| player.alive && !player.spectator)
        .filter(|player| {
            let (dx, dy, dz) = (
                player.feet.x - pos.x,
                player.feet.y - pos.y,
                player.feet.z - pos.z,
            );
            dx * dx + dy * dy + dz * dz <= 192.0 * 192.0
        })
        .map(|player| player.entity_id)
        .collect();
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(data) = data_mut(mob) else {
        return;
    };
    for player in data.boss.players().to_vec() {
        if !in_range.contains(&player) {
            data.boss.remove_player(player);
        }
    }
    for player in in_range {
        data.boss.add_player(player);
    }
    data.boss.set_name(name);
}

/// `getDisplayName`: the custom name when it decodes, else the translatable one.
fn boss_name(base: &crate::entity::EntityBase) -> plank_types::TextComponent {
    use plank_items::components::text::decode_component;
    use plank_items::ops::NbtOps;
    base.custom_name
        .as_ref()
        .and_then(|tag| decode_component(&NbtOps, tag, 0).ok())
        .unwrap_or_else(wither_name)
}

/// Queues the bar's operations as [`EntityEvent::BossBar`].
fn drain_boss_events(world: &mut dyn BlockWorld, id: i32) {
    let updates = {
        let Some(entity) = world.context().entities.get_mut(id) else {
            return;
        };
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            return;
        };
        let Some(data) = data_mut(mob) else {
            return;
        };
        data.boss.drain()
    };
    for update in updates {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::BossBar(Box::new(update)));
    }
}

/// The skull launch towards a living target of head `head` (`performRangedAttack(head,
/// target)`).
fn launch_skull_at(cx: &mut AiCx<'_, '_>, head: usize, target: EntityRef) {
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    let eye = facts.eye_pos.y - facts.pos.y;
    let tx = facts.pos.x;
    let ty = facts.pos.y + eye * 0.5;
    let tz = facts.pos.z;
    let dangerous = head == 0 && cx.mob.e().next_float() < 0.001;
    launch_skull(cx, head, tx, ty, tz, dangerous);
}

/// `performRangedAttack(head, tx, ty, tz, dangerous)`: level event 1024 unless silent, then a
/// skull from the head.
fn launch_skull(cx: &mut AiCx<'_, '_>, head: usize, tx: f64, ty: f64, tz: f64, dangerous: bool) {
    if !cx.mob.base().silent {
        let pos = cx.mob.base().block_pos();
        cx.mob
            .world
            .context()
            .events
            .entities
            .push(EntityEvent::LevelEvent {
                event: 1024,
                pos,
                data: 0,
            });
    }
    let (hx, hy, hz) = head_position(cx.mob, head);
    let direction = Vec3::new(tx - hx, ty - hy, tz - hz);
    crate::entity::projectile::wither_skull::launch(
        cx.mob.world,
        cx.mob.id,
        Vec3::new(hx, hy, hz),
        direction,
        dangerous,
    );
}

/// `getHeadX/Y/Z(index)` of the mob (index 0 the centre head).
pub fn head_position(cx: &MobCtx<'_>, index: usize) -> (f64, f64, f64) {
    let base = cx.base();
    let body_yaw = cx.mob().mob.body.body_yaw;
    let scale = cx.mob().living.attributes.value("minecraft:scale");
    #[allow(clippy::cast_precision_loss, reason = "three heads")]
    let angle = (body_yaw + 180.0 * (index as f32 - 1.0)) * (std::f32::consts::PI / 180.0);
    let (x, z) = if index == 0 {
        (base.pos.x, base.pos.z)
    } else {
        let cos = f64::from(crate::interaction::place_context::mth_cos(f64::from(angle)));
        let sin = f64::from(crate::interaction::place_context::mth_sin(f64::from(angle)));
        (
            base.pos.x + cos * HEAD_SIDE * scale,
            base.pos.z + sin * HEAD_SIDE * scale,
        )
    };
    let height = if index == 0 {
        HEAD_HEIGHT_CENTER
    } else {
        HEAD_HEIGHT_SIDE
    };
    (x, base.pos.y + f64::from(height) * scale, z)
}

/// `WitherBoss.aiStep`'s motion part, before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let head_target = alternative_target(cx.mob(), 0);
    let target = if head_target > 0 {
        if cx
            .world
            .players()
            .iter()
            .any(|p| p.entity_id == head_target)
        {
            cx.living(EntityRef::Player(head_target))
        } else {
            cx.living(EntityRef::Stored(head_target))
        }
    } else {
        None
    };
    let powered = is_powered(cx.mob());
    let pos = cx.base().pos;
    let mut motion = cx.base().motion;
    motion.y *= 0.6;
    if let Some(target) = target {
        let mut yd = motion.y;
        if pos.y < target.pos.y || (!powered && pos.y < target.pos.y + 5.0) {
            yd = yd.max(0.0);
            yd += 0.3 - yd * 0.6;
        }
        let delta_x = target.pos.x - pos.x;
        let delta_z = target.pos.z - pos.z;
        if delta_x * delta_x + delta_z * delta_z > 9.0 {
            let length = delta_x.hypot(delta_z);
            if length > 0.0 {
                motion.x += delta_x / length * 0.3 - motion.x * 0.6;
                motion.z += delta_z / length * 0.3 - motion.z * 0.6;
            }
        }
        motion.y = yd;
    }
    let horizontal = motion.x * motion.x + motion.z * motion.z;
    let base = cx.base_mut();
    base.motion = motion;
    if horizontal > 0.05 {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let yaw = (crate::util::mth::atan2(motion.z, motion.x) * 180.0 / std::f64::consts::PI)
            as f32
            - 90.0;
        base.yaw = yaw;
    }
}

/// The species part of `aiStep` (none: the head rotations are render state).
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

/// The species part of `hurtServer` before the living one (`WitherBoss.hurtServer`'s gates):
/// `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = amount;
    let (invul, powered, invulnerable) = {
        let entity = world.context_ref().entities.get(id)?;
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            return Some(HurtOutcome::default());
        };
        (
            data(mob).map_or(0, |data| data.invulnerable_ticks),
            is_powered(mob),
            entity.base.invulnerable,
        )
    };
    let bypasses = source.is_tagged("minecraft:bypasses_invulnerability");
    if invulnerable && !bypasses {
        // The base invulnerability: the living pipeline refuses it, no timer.
        return None;
    }
    if invul > 0 && !bypasses {
        return Some(HurtOutcome::default());
    }
    if source.is_tagged("minecraft:wither_immune_to") {
        return Some(HurtOutcome::default());
    }
    if source_cause_is_wither(world, source) {
        return Some(HurtOutcome::default());
    }
    if powered && source_direct_is_arrow_or_wind_charge(world, source) {
        return Some(HurtOutcome::default());
    }
    if source_cause_is_wither_friend(world, source) {
        return Some(HurtOutcome::default());
    }
    if let Some(entity) = world.context().entities.get_mut(id)
        && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = data_mut(mob)
    {
        if data.destroy_blocks_tick <= 0 {
            data.destroy_blocks_tick = DESTROY_BLOCKS_DELAY;
        }
        for idle in &mut data.idle_head_updates {
            *idle += 3;
        }
    }
    None
}

/// The `minecraft:entity_type` id of an entity reference when it is a stored record.
fn stored_type(world: &dyn BlockWorld, entity: EntityRef) -> Option<i32> {
    match entity {
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.type_id),
        EntityRef::Player(_) => None,
    }
}

/// Whether the source's causing (or direct) entity is a wither.
fn source_cause_is_wither(world: &dyn BlockWorld, source: &DamageSource) -> bool {
    source
        .causing
        .into_iter()
        .chain(source.direct)
        .filter_map(|entity| stored_type(world, entity))
        .any(|type_id| crate::entity::types::type_name(type_id) == Some("minecraft:wither"))
}

/// Whether the source's causing entity is in `#wither_friends`.
fn source_cause_is_wither_friend(world: &dyn BlockWorld, source: &DamageSource) -> bool {
    let type_id = match source.causing {
        Some(EntityRef::Stored(id)) => world
            .context_ref()
            .entities
            .get(id)
            .map_or(-1, |entity| entity.base.type_id),
        Some(EntityRef::Player(_)) => crate::entity::store::player_type_id(),
        None => return false,
    };
    type_id >= 0 && crate::entity::mob::tick::type_tagged(type_id, "minecraft:wither_friends")
}

/// Whether the direct entity is an arrow (a trident included) or a wind charge.
fn source_direct_is_arrow_or_wind_charge(world: &dyn BlockWorld, source: &DamageSource) -> bool {
    let Some(EntityRef::Stored(id)) = source.direct else {
        return false;
    };
    world.context_ref().entities.get(id).is_some_and(|entity| {
        matches!(&entity.kind, crate::entity::EntityKind::Projectile(projectile)
            if projectile.kind.is_arrow()
                || matches!(projectile.kind, ProjectileKind::WindCharge(_) | ProjectileKind::IceBall(_)))
    })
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
        ambient: sound("minecraft:entity.wither.ambient"),
        hurt: sound("minecraft:entity.wither.hurt"),
        death: sound("minecraft:entity.wither.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: `xpReward` 50 plus the worn items (the shared monster base is 5).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let base = super::super::drops::base_experience_reward(cx);
    if base > 0 { base + 45 } else { base }
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`: the centre head.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = power;
    launch_skull_at(cx, 0, target);
}

/// `FlyingMoveControl(maxTurn 10, hoversInPlace false)`.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (jump, nav_done);
    if moves.operation != MoveOperation::MoveTo {
        // `hoversInPlace` false: gravity comes back, and the inputs stop.
        set_no_gravity(cx.world, cx.id, false);
        let body = &mut cx.mob_mut().mob.body;
        body.yya = 0.0;
        body.zza = 0.0;
        return true;
    }
    moves.operation = MoveOperation::Wait;
    set_no_gravity(cx.world, cx.id, true);
    let pos = cx.base().pos;
    let wanted = moves.wanted;
    let (xd, yd, zd) = (wanted.x - pos.x, wanted.y - pos.y, wanted.z - pos.z);
    let distance_sqr = xd * xd + yd * yd + zd * zd;
    if distance_sqr < f64::from(2.500_000_3e-7_f32) {
        let body = &mut cx.mob_mut().mob.body;
        body.yya = 0.0;
        body.zza = 0.0;
        return true;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let yaw_toward = (crate::util::mth::atan2(zd, xd) * 180.0 / std::f64::consts::PI) as f32 - 90.0;
    let yaw = crate::entity::ai::control::rotlerp(cx.base().yaw, yaw_toward, 90.0);
    cx.base_mut().yaw = yaw;
    let on_ground = cx.base().on_ground;
    let speed = if on_ground {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let speed = (moves.speed_modifier * cx.attribute("minecraft:movement_speed")) as f32;
        speed
    } else {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let speed = (moves.speed_modifier * cx.attribute("minecraft:flying_speed")) as f32;
        speed
    };
    cx.mob_mut().mob.body.speed = speed;
    let horizontal = xd.hypot(zd);
    if yd.abs() > 1.0e-5 || horizontal > 1.0e-5 {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let pitch_toward =
            (-(crate::util::mth::atan2(yd, horizontal) * 180.0 / std::f64::consts::PI)) as f32;
        let pitch = crate::entity::ai::control::rotlerp(cx.base().pitch, pitch_toward, 10.0);
        cx.base_mut().pitch = pitch;
        let yya = if yd > 0.0 { speed } else { -speed };
        cx.mob_mut().mob.body.yya = yya;
    }
    true
}

/// `setNoGravity`: the field and the synched `DATA_NO_GRAVITY`.
fn set_no_gravity(world: &mut dyn BlockWorld, id: i32, no_gravity: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    entity.base.no_gravity = no_gravity;
    if let Some(slot) = index(entity.base.type_id, "DATA_NO_GRAVITY") {
        entity.base.data.set(slot, DataValue::Boolean(no_gravity));
    }
}

/// Whether `addEffect` takes an effect: the wither takes none at all (`WitherBoss.addEffect` is
/// overridden to return false, whatever the effect; its `canBeAffected` refuses only wither).
pub fn accepts_add_effect(entity_type: &str) -> bool {
    entity_type != "minecraft:wither"
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
        && !crate::entity::mob::tick::type_tagged(target.type_id, "minecraft:wither_friends")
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

/// Whether the kind replaces the ground `travel` (it does not: the living travel with the
/// flying move control's inputs).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` (none).
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `canStandOnFluid(fluid)`.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep` (the wither is not).
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `remove`: the boss bar leaves every viewer.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let updates = {
        let Some(entity) = world.context().entities.get_mut(id) else {
            return;
        };
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            return;
        };
        let Some(data) = data_mut(mob) else {
            return;
        };
        data.boss.remove_all_players();
        data.boss.drain()
    };
    for update in updates {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::BossBar(Box::new(update)));
    }
}

/// `removeWhenFarAway`: never (its `checkDespawn` keeps it).
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    Some(false)
}

/// `dropCustomDeathLoot`: the nether star.
pub fn capture_custom_drops(world: &dyn BlockWorld, id: i32, items: &mut Vec<ItemStack>) {
    let is_wither = world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => {
                matches!(mob.species, super::super::species::Species::Wither(_))
            }
            _ => false,
        });
    if !is_wither {
        return;
    }
    if let Some(star) = ItemId::from_name("minecraft:nether_star") {
        items.push(ItemStack::of(star, 1));
    }
}

/// The wither's goals.
#[derive(Debug, Clone, PartialEq)]
pub enum WitherGoal {
    /// `WitherBoss.WitherDoNothingGoal` (MOVE, JUMP, LOOK): runs only while charging.
    DoNothing,
    /// `WaterAvoidingRandomFlyingGoal`.
    RandomFly(WitherRandomFly),
}

impl WitherGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[Self::DoNothing, Self::RandomFly(WitherRandomFly::NEW)];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::DoNothing => MOVE | JUMP | LOOK,
            Self::RandomFly(_) => MOVE,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::DoNothing => "WitherDoNothingGoal",
            Self::RandomFly(_) => "WaterAvoidingRandomFlyingGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::DoNothing => data(cx.mob.mob()).is_some_and(|data| data.invulnerable_ticks > 0),
            Self::RandomFly(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::DoNothing => self.can_use(cx),
            Self::RandomFly(_) => WitherRandomFly::can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::DoNothing => {}
            Self::RandomFly(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::DoNothing => {}
            Self::RandomFly(_) => WitherRandomFly::stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::DoNothing => {}
            Self::RandomFly(_) => WitherRandomFly::tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::RandomFly(_))
    }
}

/// `WaterAvoidingRandomFlyingGoal`'s state.
#[derive(Debug, Clone, PartialEq)]
pub struct WitherRandomFly {
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
}

impl WitherRandomFly {
    /// A fresh goal.
    pub const NEW: Self = Self { wanted: Vec3::ZERO };

    /// `canUse`: the idle checks of `RandomStrollGoal`, then a flying position.
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if cx.mob.mob().mob.body.no_action_time >= 100 {
            return false;
        }
        if cx.mob.e().next_int(reduced_tick_delay(120)) != 0 {
            return false;
        }
        let Some(pos) = flying_position(cx) else {
            return false;
        };
        self.wanted = pos;
        true
    }

    /// `canContinueToUse`: the navigation is not done.
    fn can_continue(cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `start`: moves to the picked position.
    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Vec3 { x, y, z } = self.wanted;
        cx.nav.move_to_pos(cx.mob, x, y, z, 1.0);
    }

    /// `stop`: the navigation stops.
    fn stop(cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
    }

    /// `tick`: nothing.
    fn tick(_cx: &mut AiCx<'_, '_>) {}
}

/// `WaterAvoidingRandomFlyingGoal.getPosition`: the hover position, else the air and water one.
fn flying_position(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    let view = crate::interaction::clip::view_vector(cx.mob.base().pitch, cx.mob.base().yaw);
    hover_pos(cx, 8, 7, view.x, view.z, 3, 1)
        .or_else(|| air_and_water_pos(cx, 8, 4, -2, view.x, view.z))
}

/// `HoverRandomPos.getPos(mob, horizontal, vertical, xDir, zDir, maxRadians, hoverMax,
/// hoverMin)`.
fn hover_pos(
    cx: &mut AiCx<'_, '_>,
    horizontal: i32,
    vertical: i32,
    x_dir: f64,
    z_dir: f64,
    hover_max: i32,
    hover_min: i32,
) -> Option<Vec3> {
    use crate::entity::ai::random_pos;
    let restrict = random_pos::mob_restricted(cx.mob, f64::from(horizontal));
    let AiCx { mob, nav, .. } = cx;
    let mob = &mut **mob;
    let nav = &mut **nav;
    random_pos::generate_random_pos(
        mob,
        |cx| {
            let direction = random_pos::random_direction_within_radians(
                cx,
                0.0,
                f64::from(horizontal),
                vertical,
                0,
                x_dir,
                z_dir,
                f64::from(std::f32::consts::FRAC_PI_2),
            )?;
            let pos = random_pos::pos_toward_direction(cx, f64::from(horizontal), direction);
            if random_pos::is_outside_limits(cx.world.as_dyn(), pos)
                || (restrict && !random_pos::is_within_home(cx, pos))
                || !nav.is_stable_destination(cx, pos)
            {
                return None;
            }
            let amount = cx.e().next_int(hover_max - hover_min + 1) + hover_min;
            let max_y = cx.world.min_y() + cx.world.height() - 1;
            let pos = move_up_to_above_solid(cx.world.as_dyn(), pos, amount, max_y);
            let water = crate::fluids::state::fluid_state(cx.world.state(pos)).is_water();
            if water || random_pos::has_malus(cx, nav, pos) {
                None
            } else {
                Some(pos)
            }
        },
        |cx, pos| f64::from(random_pos::walk_target_value(cx, pos)),
    )
}

/// `AirAndWaterRandomPos.getPos(mob, horizontal, vertical, flyingHeight, xDir, zDir,
/// maxRadians)`.
fn air_and_water_pos(
    cx: &mut AiCx<'_, '_>,
    horizontal: i32,
    vertical: i32,
    flying_height: i32,
    x_dir: f64,
    z_dir: f64,
) -> Option<Vec3> {
    use crate::entity::ai::random_pos;
    let restrict = random_pos::mob_restricted(cx.mob, f64::from(horizontal));
    let AiCx { mob, nav, .. } = cx;
    let mob = &mut **mob;
    let nav = &mut **nav;
    random_pos::generate_random_pos(
        mob,
        |cx| {
            let direction = random_pos::random_direction_within_radians(
                cx,
                0.0,
                f64::from(horizontal),
                vertical,
                flying_height,
                x_dir,
                z_dir,
                f64::from(std::f32::consts::FRAC_PI_2),
            )?;
            let pos = random_pos::pos_toward_direction(cx, f64::from(horizontal), direction);
            if random_pos::is_outside_limits(cx.world.as_dyn(), pos)
                || (restrict && !random_pos::is_within_home(cx, pos))
            {
                return None;
            }
            let max_y = cx.world.min_y() + cx.world.height() - 1;
            let pos = random_pos::move_up_out_of_solid(pos, max_y, |p| {
                random_pos::is_solid(cx.world.as_dyn(), p)
            });
            if random_pos::has_malus(cx, nav, pos) {
                None
            } else {
                Some(pos)
            }
        },
        |cx, pos| f64::from(random_pos::walk_target_value(cx, pos)),
    )
}

/// `RandomPos.moveUpToAboveSolid(pos, amount, maxY, solid)`.
fn move_up_to_above_solid(
    world: &dyn BlockWorld,
    pos: BlockPos,
    amount: i32,
    max_y: i32,
) -> BlockPos {
    let solid = |p: BlockPos| crate::entity::ai::random_pos::is_solid(world, p);
    if amount < 0 || !solid(pos) {
        return pos;
    }
    let mut y = pos.y + 1;
    while y <= max_y && solid(BlockPos::new(pos.x, y, pos.z)) {
        y += 1;
    }
    let first_non_solid = y;
    while y <= max_y && y - first_non_solid < amount {
        y += 1;
        if solid(BlockPos::new(pos.x, y, pos.z)) {
            y -= 1;
            break;
        }
    }
    BlockPos::new(pos.x, y, pos.z)
}

#[cfg(test)]
#[path = "ws_tests.rs"]
mod ws_tests;
