//! Target goals (M11a design §5 GL, A2.3, A5): `TargetGoal`'s shared rules,
//! `HurtByTargetGoal` and `NearestAttackableTargetGoal`, plus the entity classes the goal
//! library searches for ([`EntityClass`]).
//!
//! Paper's reasons for the `entity.target` hook: `CLOSEST_PLAYER` / `CLOSEST_ENTITY` when a
//! nearest target is taken, `TARGET_ATTACKED_ENTITY` for the hurt-by target,
//! `TARGET_ATTACKED_NEARBY_ENTITY` for the alerted mobs, `FORGOT_TARGET` on stop and
//! `CLOSEST_ENTITY` for the re-assertion in `canContinueToUse` (no event when unchanged).

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use super::tame::tame_data;
use super::{Flags, TARGET, reduced_tick_delay};
use crate::entity::EntityRef;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::mob::{MobCtx, kinds, player_facts};
use crate::hooks::TargetReason;

/// `Attributes.FOLLOW_RANGE`.
pub const FOLLOW_RANGE: &str = "minecraft:follow_range";

/// A Java class the goal library searches for (`getEntitiesOfClass`, `canMate`'s class
/// test): which entity types belong to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EntityClass {
    /// `Player`.
    #[default]
    Player,
    /// `AbstractVillager`: villagers and wandering traders.
    AbstractVillager,
    /// `IronGolem`.
    IronGolem,
    /// `Turtle`.
    Turtle,
    /// `Wolf`.
    Wolf,
    /// `Fox` (M11d GT).
    Fox,
    /// `AbstractSkeleton`: the skeleton and its variants (M11d WF).
    AbstractSkeleton,
    /// `Zombie` and its subclasses (husk, drowned, zombie villager, zombified piglin).
    Zombie,
    /// `Raider`: the types of `#minecraft:raiders` (the illagers, the ravager, the witch).
    Raider,
    /// `AbstractPiglin`: the piglin and the piglin brute (a zombified piglin is a `Zombie`).
    AbstractPiglin,
    /// `AbstractIllager`: the pillager, vindicator, evoker and illusioner (neither the witch
    /// nor the ravager).
    AbstractIllager,
    /// `Llama`: the llama and the trader llama.
    Llama,
    /// `Guardian`: the guardian and the elder guardian (M11c1 GS).
    Guardian,
    /// A class without subclasses: exactly this entity type.
    Exact(i32),
    /// `Mob` (M11c1 IP, IS): every living entity but players and armor stands.
    Mob,
    /// `Monster`: the monster species (M11d RB, the rabbit's avoid goal).
    Monster,
    /// `LivingEntity` (M11c1 IP): every living entity.
    Living,
    /// `Animal` (M11d FO): the fox prey goal's class. The class filter is only a prefilter
    /// here: every ageable species, narrowed by the goal's selector.
    Animal,
    /// `AbstractFish` (M11d FO): the schooling fish class of the fox's fish target.
    AbstractFish,
}

impl EntityClass {
    /// The class of a mob of type `type_id` (`mob.getClass()`): the zombie family for a
    /// zombie, else the exact type.
    pub fn of_type(type_id: i32) -> Self {
        if crate::entity::types::type_name(type_id) == Some("minecraft:zombie") {
            Self::Zombie
        } else {
            Self::Exact(type_id)
        }
    }

    /// Whether an entity of type `type_id` is an instance of the class.
    pub fn matches(self, type_id: i32) -> bool {
        /// The type ids of the named classes' members, looked up once (this test runs for
        /// every candidate of a target scan).
        struct Ids {
            player: i32,
            villagers: [i32; 2],
            iron_golem: i32,
            turtle: i32,
            wolf: i32,
            piglins: [i32; 2],
        }
        static IDS: std::sync::OnceLock<Ids> = std::sync::OnceLock::new();
        let ids = IDS.get_or_init(|| {
            let id = |name: &str| crate::entity::types::type_id(name).unwrap_or(i32::MIN);
            Ids {
                player: id("minecraft:player"),
                villagers: ["minecraft:villager", "minecraft:wandering_trader"].map(id),
                iron_golem: id("minecraft:iron_golem"),
                turtle: id("minecraft:turtle"),
                wolf: id("minecraft:wolf"),
                piglins: ["minecraft:piglin", "minecraft:piglin_brute"].map(id),
            }
        });
        match self {
            Self::Player => type_id == ids.player,
            Self::AbstractVillager => ids.villagers.contains(&type_id),
            Self::IronGolem => type_id == ids.iron_golem,
            Self::Turtle => type_id == ids.turtle,
            Self::Wolf => type_id == ids.wolf,
            Self::Fox => crate::entity::types::type_name(type_id) == Some("minecraft:fox"),
            Self::AbstractSkeleton => matches!(
                crate::entity::types::type_name(type_id),
                Some(
                    "minecraft:skeleton"
                        | "minecraft:stray"
                        | "minecraft:bogged"
                        | "minecraft:parched"
                        | "minecraft:wither_skeleton"
                )
            ),
            Self::Zombie => crate::entity::types::is_zombie(type_id),
            Self::AbstractPiglin => ids.piglins.contains(&type_id),
            Self::AbstractIllager => matches!(
                crate::entity::types::type_name(type_id),
                Some(
                    "minecraft:pillager"
                        | "minecraft:vindicator"
                        | "minecraft:evoker"
                        | "minecraft:illusioner"
                )
            ),
            Self::Llama => matches!(
                crate::entity::types::type_name(type_id),
                Some("minecraft:llama" | "minecraft:trader_llama")
            ),
            Self::Raider => crate::entity::mob::tick::type_tagged(type_id, "minecraft:raiders"),
            Self::Guardian => matches!(
                crate::entity::types::type_name(type_id),
                Some("minecraft:guardian" | "minecraft:elder_guardian")
            ),
            Self::Exact(id) => id == type_id,
            Self::Mob => {
                type_id != ids.player
                    && crate::entity::types::type_name(type_id) != Some("minecraft:armor_stand")
            }
            Self::Monster => crate::entity::mob::species::Species::for_type(type_id).is_monster(),
            Self::Living => true,
            Self::Animal => crate::entity::mob::species::Species::for_type(type_id).is_ageable(),
            Self::AbstractFish => matches!(
                crate::entity::types::type_name(type_id),
                Some(
                    "minecraft:cod"
                        | "minecraft:salmon"
                        | "minecraft:tropical_fish"
                        | "minecraft:pufferfish"
                )
            ),
        }
    }
}

/// A target selector of a `NearestAttackableTargetGoal`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TargetSelector {
    /// None.
    #[default]
    None,
    /// `Turtle.BABY_ON_LAND_SELECTOR`: a baby AND not in water.
    TurtleBabyOnLand,
    /// ZF: `Drowned.okTarget` (at night or in water), tested with the mob.
    DrownedOkTarget,
    /// ZF: `NeutralMob.isAngryAt`, tested with the mob.
    AngryAt,
    /// IP: not a baby (the ravager's villager goal).
    NotBaby,
    /// The trader llama's zombie goal: any zombie but a zombified piglin.
    NotZombifiedPiglin,
    /// IP: `LivingEntity.attackable()` (the vindicator's Johnny goal): not an armor stand.
    Attackable,
    /// NF: the ghast's `Math.abs(target.getY() - ghast.getY()) <= 4`, tested with the mob.
    WithinHeight4,
    /// `Wolf.PREY_SELECTOR`: a sheep, a rabbit or a fox (M11d WF).
    WolfPrey,
    /// M11d FO: the fox's land prey, a chicken or a rabbit.
    FoxLandPrey,
    /// M11d FO: the fox's fish prey, a schooling fish.
    FoxFish,
    /// M11d LL: `LlamaAttackWolfGoal`'s untamed wolf (the tame test needs the wolf's data and
    /// is a documented difference; every wolf is a candidate here).
    WolfNotTame,
    /// M11d IG: `target instanceof Enemy` (the snow golem's target; the iron golem's creeper
    /// exclusion is its `canAttack`).
    Enemy,
    /// M11d GT: the polar bear's fox goal, only for an adult (`!this.isBaby()`), tested with
    /// the mob.
    MobNotBaby,
    /// WS: `WitherBoss.LIVING_ENTITY_SELECTOR`: not in `#wither_friends` and attackable (not
    /// an armor stand).
    NotWitherFriends,
    /// WPS: the witch's healing goal selector: the mob has an active raid and the target is
    /// not a witch (`hasActiveRaid() && !target.is(EntityTypes.WITCH)`).
    HealableRaider,
}

impl TargetSelector {
    fn function(self) -> Option<fn(&LivingFacts) -> bool> {
        match self {
            Self::None
            | Self::DrownedOkTarget
            | Self::AngryAt
            | Self::WithinHeight4
            | Self::MobNotBaby
            | Self::HealableRaider => None,
            Self::TurtleBabyOnLand => Some(|facts: &LivingFacts| facts.baby && !facts.in_water),
            Self::NotBaby => Some(|facts: &LivingFacts| !facts.baby),
            Self::NotZombifiedPiglin => Some(|facts: &LivingFacts| {
                crate::entity::types::type_name(facts.type_id) != Some("minecraft:zombified_piglin")
            }),
            Self::Attackable => Some(|facts: &LivingFacts| {
                crate::entity::types::type_name(facts.type_id) != Some("minecraft:armor_stand")
            }),
            Self::WolfPrey => Some(|facts: &LivingFacts| {
                matches!(
                    crate::entity::types::type_name(facts.type_id),
                    Some("minecraft:sheep" | "minecraft:rabbit" | "minecraft:fox")
                )
            }),
            Self::FoxLandPrey => Some(|facts: &LivingFacts| {
                matches!(
                    crate::entity::types::type_name(facts.type_id),
                    Some("minecraft:chicken" | "minecraft:rabbit")
                )
            }),
            Self::FoxFish => Some(|facts: &LivingFacts| {
                matches!(
                    crate::entity::types::type_name(facts.type_id),
                    Some("minecraft:cod" | "minecraft:salmon" | "minecraft:tropical_fish")
                )
            }),
            Self::WolfNotTame => Some(|facts: &LivingFacts| {
                matches!(
                    crate::entity::types::type_name(facts.type_id),
                    Some("minecraft:wolf")
                )
            }),
            Self::Enemy => Some(|facts: &LivingFacts| {
                crate::entity::mob::species::Species::type_is_enemy(facts.type_id)
            }),
            Self::NotWitherFriends => Some(|facts: &LivingFacts| {
                crate::entity::types::type_name(facts.type_id) != Some("minecraft:armor_stand")
                    && !crate::entity::mob::tick::type_tagged(
                        facts.type_id,
                        "minecraft:wither_friends",
                    )
            }),
        }
    }

    /// The part of the selector that needs the mob (pure: no draws), applied to the
    /// candidates before the search.
    fn test_with_mob(self, mob: &MobCtx<'_>, facts: &LivingFacts) -> bool {
        match self {
            Self::DrownedOkTarget => crate::entity::mob::kinds::drowned::ok_target(mob, facts),
            Self::AngryAt => crate::entity::mob::anger::is_angry_at(mob, facts),
            Self::WithinHeight4 => (facts.pos.y - mob.base().pos.y).abs() <= 4.0,
            Self::MobNotBaby => !mob.mob().is_baby(),
            Self::HealableRaider => {
                crate::village::raid_raider::has_active_raid(mob.world.as_dyn(), mob.base().uuid)
                    && crate::entity::types::type_name(facts.type_id) != Some("minecraft:witch")
            }
            Self::None
            | Self::TurtleBabyOnLand
            | Self::NotBaby
            | Self::NotZombifiedPiglin
            | Self::Attackable
            | Self::WolfPrey
            | Self::FoxLandPrey
            | Self::FoxFish
            | Self::WolfNotTame
            | Self::Enemy
            | Self::NotWitherFriends => true,
        }
    }
}

/// The squared distance between two points.
pub(crate) fn dist_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

/// `aabb.inflate(x, y, z)`.
pub(crate) fn inflate(aabb: Aabb, x: f64, y: f64, z: f64) -> Aabb {
    [
        aabb[0] - x,
        aabb[1] - y,
        aabb[2] - z,
        aabb[3] + x,
        aabb[4] + y,
        aabb[5] + z,
    ]
}

/// The facts of every player of the level, in join order.
pub(crate) fn players(mob: &MobCtx<'_>) -> Vec<LivingFacts> {
    mob.world.players().iter().map(player_facts).collect()
}

/// `getNearestEntity(candidates, conditions, mob, from)`: every candidate is tested in order
/// (so line of sight is cast for each), and the nearest passing one to `from` wins; a tie
/// keeps the earlier one. A creative player fails a combat test before any raycast
/// (`Player.canBeSeenAsEnemy` in [`crate::entity::ai::targeting::can_be_seen_as_enemy`]).
pub(crate) fn nearest(
    cx: &mut AiCx<'_, '_>,
    candidates: &[LivingFacts],
    conditions: &TargetingConditions,
    from: Vec3,
) -> Option<LivingFacts> {
    let mut best: Option<(f64, LivingFacts)> = None;
    for facts in candidates {
        if !conditions.test(cx.mob, Some(&mut *cx.sensing), facts) {
            continue;
        }
        let dist = dist_sqr(facts.pos, from);
        if best.as_ref().is_none_or(|(nearest, _)| dist < *nearest) {
            best = Some((dist, *facts));
        }
    }
    best.map(|(_, facts)| facts)
}

/// `Mob.isWithinHome(pos)` for a block position.
pub(crate) fn within_home(mob: &MobCtx<'_>, pos: plank_types::BlockPos) -> bool {
    let Some((home, radius)) = mob.mob().mob.home else {
        return true;
    };
    if radius == -1 {
        return true;
    }
    let (dx, dy, dz) = (
        f64::from(pos.x - home.x),
        f64::from(pos.y - home.y),
        f64::from(pos.z - home.z),
    );
    dx * dx + dy * dy + dz * dz < f64::from(radius) * f64::from(radius)
}

/// The block position holding `pos`.
pub(crate) fn block_of(pos: Vec3) -> plank_types::BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
    plank_types::BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `TargetGoal`'s state and shared rules.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetBase {
    /// `mustSee`.
    pub must_see: bool,
    /// `mustReach`.
    pub must_reach: bool,
    /// `reachCache`: 0 empty, 1 can reach, 2 cannot.
    pub reach_cache: u8,
    /// `reachCacheTime`.
    pub reach_cache_time: i32,
    /// `unseenTicks`.
    pub unseen_ticks: i32,
    /// `targetMob`.
    pub target_mob: Option<EntityRef>,
    /// `unseenMemoryTicks` (60).
    pub unseen_memory_ticks: i32,
}

impl Default for TargetBase {
    fn default() -> Self {
        Self::new(false, false)
    }
}

impl TargetBase {
    /// `new TargetGoal(mob, mustSee, mustReach)`.
    pub const fn new(must_see: bool, must_reach: bool) -> Self {
        Self {
            must_see,
            must_reach,
            reach_cache: 0,
            reach_cache_time: 0,
            unseen_ticks: 0,
            target_mob: None,
            unseen_memory_ticks: 60,
        }
    }

    /// `canContinueToUse`: the target (or the remembered one) still attackable, within the
    /// follow range, seen recently enough when `mustSee`; the target is set again.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = cx.mob.target().or(self.target_mob) else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if !kinds::can_attack(cx.mob, &facts) {
            return false;
        }
        let within = cx.mob.attribute(FOLLOW_RANGE);
        if dist_sqr(cx.mob.base().pos, facts.pos) > within * within {
            return false;
        }
        if self.must_see {
            if cx.sensing.has_line_of_sight(cx.mob, target) {
                self.unseen_ticks = 0;
            } else {
                self.unseen_ticks += 1;
                if self.unseen_ticks > reduced_tick_delay(self.unseen_memory_ticks) {
                    return false;
                }
            }
        }
        cx.mob.set_target(Some(target), TargetReason::ClosestEntity);
        true
    }

    /// `start`.
    pub fn start(&mut self) {
        self.reach_cache = 0;
        self.reach_cache_time = 0;
        self.unseen_ticks = 0;
    }

    /// `stop`: the target forgotten.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.mob.set_target(None, TargetReason::ForgotTarget);
        self.target_mob = None;
    }

    /// `canAttack(target, conditions)`: the conditions, the home restriction and the reach
    /// cache when `mustReach`.
    pub fn can_attack(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        facts: &LivingFacts,
        conditions: &TargetingConditions,
    ) -> bool {
        if !conditions.test(cx.mob, Some(&mut *cx.sensing), facts) {
            return false;
        }
        if !within_home(cx.mob, block_of(facts.pos)) {
            return false;
        }
        if self.must_reach {
            self.reach_cache_time -= 1;
            if self.reach_cache_time <= 0 {
                self.reach_cache = 0;
            }
            if self.reach_cache == 0 {
                self.reach_cache = if self.can_reach(cx, facts) { 1 } else { 2 };
            }
            if self.reach_cache == 2 {
                return false;
            }
        }
        true
    }

    /// `canReach(target)`: a fresh reach cache time (one draw), then a path to the target
    /// whose end node is within 1.5 blocks of the target block horizontally.
    fn can_reach(&mut self, cx: &mut AiCx<'_, '_>, facts: &LivingFacts) -> bool {
        self.reach_cache_time = reduced_tick_delay(10 + cx.mob.e().next_int(5));
        let Some(path) = cx.nav.create_path_to_entity(cx.mob, facts.entity, 0) else {
            return false;
        };
        let Some(last) = path.end_node() else {
            return false;
        };
        let target = block_of(facts.pos);
        let (dx, dz) = (last.x - target.x, last.z - target.z);
        f64::from(dx * dx + dz * dz) <= 2.25
    }
}

/// `HurtByTargetGoal`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HurtByTargetGoal {
    /// The shared target rules (`mustSee`).
    pub base: TargetBase,
    /// The classes whose damage is ignored.
    pub ignore_damage: Vec<EntityClass>,
    /// `alertSameType`.
    pub alert_same_type: bool,
    /// `toIgnoreAlert`: classes (exact types) never alerted.
    pub ignore_alert: Vec<i32>,
    /// `timestamp`: the last hurt-by timestamp acted on.
    pub timestamp: i32,
}

impl HurtByTargetGoal {
    /// `new HurtByTargetGoal(mob, ignoreDamageFromTheseTypes...)`.
    pub fn new(ignore_damage: Vec<EntityClass>) -> Self {
        Self {
            base: TargetBase::new(true, false),
            ignore_damage,
            ..Self::default()
        }
    }

    /// `setAlertOthers(exceptTheseTypes...)`: the exact entity types never alerted.
    #[must_use]
    pub fn alert_others(mut self, except: Vec<i32>) -> Self {
        self.alert_same_type = true;
        self.ignore_alert = except;
        self
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "HurtByTargetGoal"
    }

    fn conditions() -> TargetingConditions {
        TargetingConditions::combat()
            .ignore_line_of_sight()
            .ignore_invisibility_testing()
    }

    /// `canUse`: a new hurt-by timestamp with an attacker (not a player under
    /// `universal_anger`, not of an ignored class) that the mob can attack.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let state = &cx.mob.mob().mob;
        let timestamp = state.last_hurt_by_mob_stamp;
        let Some(attacker) = state.last_hurt_by_mob.map(|(entity, _)| entity) else {
            return false;
        };
        if timestamp == self.timestamp {
            return false;
        }
        let Some(facts) = cx.mob.living(attacker) else {
            return false;
        };
        if facts.is_player && cx.mob.rules().universal_anger {
            return false;
        }
        if self
            .ignore_damage
            .iter()
            .any(|class| class.matches(facts.type_id))
        {
            return false;
        }
        self.base.can_attack(cx, &facts, &Self::conditions())
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.base.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the attacker becomes the target (`TARGET_ATTACKED_ENTITY`), remembered with
    /// the timestamp; unseen memory 300; the others alerted when configured.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let attacker = cx.mob.mob().mob.last_hurt_by_mob.map(|(entity, _)| entity);
        cx.mob
            .set_target(attacker, TargetReason::TargetAttackedEntity);
        self.base.target_mob = cx.mob.target();
        self.timestamp = cx.mob.mob().mob.last_hurt_by_mob_stamp;
        self.base.unseen_memory_ticks = 300;
        if self.alert_same_type {
            self.alert(cx, attacker);
        }
        self.base.start();
    }

    /// `alertOthers`: every mob of the same class in the follow range box (±10 vertically)
    /// around the unit cube at the mob, not a spectator, without a target, not of an ignored
    /// type and, for a tamed animal, of the same owner, gets the attacker as target
    /// (`TARGET_ATTACKED_NEARBY_ENTITY`). Scoreboard teams are not modelled (no mob is allied to
    /// the attacker).
    fn alert(&self, cx: &mut AiCx<'_, '_>, attacker: Option<EntityRef>) {
        let within = cx.mob.attribute(FOLLOW_RANGE);
        let pos = cx.mob.base().pos;
        let cube = [pos.x, pos.y, pos.z, pos.x + 1.0, pos.y + 1.0, pos.z + 1.0];
        let area = inflate(cube, within, 10.0, within);
        let class = EntityClass::of_type(cx.mob.type_id());
        let me = EntityRef::Stored(cx.mob.id);
        let nearby = cx.mob.living_in(&area, &mut |facts| {
            !facts.is_player && class.matches(facts.type_id)
        });
        for other in nearby {
            let EntityRef::Stored(id) = other.entity else {
                continue;
            };
            if other.entity == me || other.spectator {
                continue;
            }
            if self.ignore_alert.contains(&other.type_id) {
                continue;
            }
            let has_target = alerted_target(cx.mob, id).is_some();
            if has_target {
                continue;
            }
            if !same_owner(cx.mob, id) {
                continue;
            }
            let mut ctx = MobCtx {
                world: &mut *cx.mob.world,
                players: &mut *cx.mob.players,
                id,
            };
            ctx.set_target(attacker, TargetReason::TargetAttackedNearbyEntity);
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.base.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// Whether the tamable mob of `cx` and the stored mob `id` of its class have the same loaded
/// owner, or neither has one. A mob that cannot be tamed calls everyone of its class.
fn same_owner(cx: &MobCtx<'_>, id: i32) -> bool {
    let Some(own) = tame_data(cx.mob()) else {
        return true;
    };
    let theirs = match cx.world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(crate::entity::EntityKind::Mob(other)) => tame_data(other),
        _ => None,
    };
    own.owner_entity(cx) == theirs.and_then(|data| data.owner_entity(cx))
}

/// `other.getTarget()` of the stored mob `id`.
fn alerted_target(mob: &MobCtx<'_>, id: i32) -> Option<EntityRef> {
    let other = MobCtxView { mob, id };
    other.target()
}

/// A read-only look at another mob through the caller's context.
struct MobCtxView<'a, 'w> {
    mob: &'a MobCtx<'w>,
    id: i32,
}

impl MobCtxView<'_, '_> {
    fn target(&self) -> Option<EntityRef> {
        let entity = self.mob.world.context_ref().entities.get(self.id)?;
        let crate::entity::EntityKind::Mob(other) = &entity.kind else {
            return None;
        };
        let target = other.mob.target?;
        let facts = self.mob.living(target)?;
        if facts.is_player
            && (facts.creative || facts.spectator || self.mob.environment().difficulty == 0)
        {
            return None;
        }
        (!facts.invulnerable && !facts.spectator && facts.alive).then_some(target)
    }
}

/// `NearestAttackableTargetGoal`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NearestAttackableTargetGoal {
    /// The shared target rules.
    pub base: TargetBase,
    /// `targetType`.
    pub class: EntityClass,
    /// `randomInterval`, already reduced (10 → 5).
    pub random_interval: i32,
    /// The selector.
    pub selector: TargetSelector,
    /// `target`: the one found by `canUse`.
    pub target: Option<EntityRef>,
    /// `Spider.SpiderTargetGoal` (M11b CS): `canUse` fails at a light magic value of 0.5 or
    /// more, before the interval draw.
    pub dark_only: bool,
}

impl NearestAttackableTargetGoal {
    /// `new NearestAttackableTargetGoal(mob, type, randomInterval, mustSee, mustReach,
    /// selector)`.
    pub fn new(
        class: EntityClass,
        random_interval: i32,
        must_see: bool,
        must_reach: bool,
        selector: TargetSelector,
    ) -> Self {
        Self {
            base: TargetBase::new(must_see, must_reach),
            class,
            random_interval: reduced_tick_delay(random_interval),
            selector,
            target: None,
            dark_only: false,
        }
    }

    /// `new Spider.SpiderTargetGoal(spider, type)`: [`Self::simple`] that only searches in
    /// the dark (light magic value below 0.5).
    pub fn spider(class: EntityClass) -> Self {
        Self {
            dark_only: true,
            ..Self::simple(class, true)
        }
    }

    /// `new NearestAttackableTargetGoal(mob, type, mustSee)`: interval 10, no reach test,
    /// no selector.
    pub fn simple(class: EntityClass, must_see: bool) -> Self {
        Self::new(class, 10, must_see, false, TargetSelector::None)
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        if self.dark_only {
            "SpiderTargetGoal"
        } else {
            "NearestAttackableTargetGoal"
        }
    }

    /// `canUse`: `E.nextInt(randomInterval) != 0` fails first, then the search. The spider's
    /// variant fails in the light before the draw.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use_with_follow_scale(cx, 1.0)
    }

    /// [`Self::can_use`] with `getFollowDistance()` scaled: the llama's wolf goal searches at
    /// a quarter of the follow range (`LlamaAttackWolfGoal`).
    pub fn can_use_with_follow_scale(&mut self, cx: &mut AiCx<'_, '_>, scale: f32) -> bool {
        if self.dark_only && crate::entity::mob::kinds::spider::light_magic_value(cx.mob) >= 0.5 {
            return false;
        }
        if self.random_interval > 0 && cx.mob.e().next_int(self.random_interval) != 0 {
            return false;
        }
        self.find_target(cx, scale);
        self.target.is_some()
    }

    /// `findTarget`: the nearest player (join order) or entity of the class in the follow
    /// range box (index order; players only for `LivingEntity`), measured from the mob's
    /// (x, eye y, z).
    pub(crate) fn find_target(&mut self, cx: &mut AiCx<'_, '_>, scale: f32) {
        let follow = cx.mob.attribute(FOLLOW_RANGE) * f64::from(scale);
        let conditions = self.conditions(follow);
        let pos = cx.mob.base().pos;
        let from = Vec3::new(pos.x, cx.mob.eye_pos().y, pos.z);
        let candidates = if self.class == EntityClass::Player {
            players(cx.mob)
        } else {
            let area = inflate(cx.mob.base().bounding_box(), follow, follow, follow);
            let class = self.class;
            cx.mob.living_in_of(
                &area,
                &|type_id, is_player| {
                    (!is_player || class == EntityClass::Living) && class.matches(type_id)
                },
                &mut |_| true,
            )
        };
        let selector = self.selector;
        let candidates: Vec<LivingFacts> = candidates
            .into_iter()
            .filter(|facts| selector.test_with_mob(cx.mob, facts))
            .collect();
        self.target = nearest(cx, &candidates, &conditions, from).map(|facts| facts.entity);
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.base.can_continue(cx)
    }

    /// The search's conditions within `range`.
    fn conditions(&self, range: f64) -> TargetingConditions {
        let mut conditions = TargetingConditions::combat().range(range);
        conditions.selector = self.selector.function();
        conditions
    }

    /// Whether the found target still passes the search's conditions: combat, follow range,
    /// line of sight and selector. The mob's target is not set again.
    pub(crate) fn found_still_matches(&self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(facts) = self.target.and_then(|target| cx.mob.living(target)) else {
            return false;
        };
        let follow = cx.mob.attribute(FOLLOW_RANGE);
        self.selector.test_with_mob(cx.mob, &facts)
            && self
                .conditions(follow)
                .test(cx.mob, Some(&mut *cx.sensing), &facts)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the found target is set (`CLOSEST_PLAYER` or `CLOSEST_ENTITY`).
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let reason = match self.target {
            Some(EntityRef::Player(_)) => TargetReason::ClosestPlayer,
            _ => TargetReason::ClosestEntity,
        };
        cx.mob.set_target(self.target, reason);
        self.base.start();
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.base.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

#[cfg(test)]
#[path = "gl_test_support.rs"]
pub(crate) mod gl_test_support;

#[cfg(test)]
#[path = "target_tests.rs"]
mod tests;
