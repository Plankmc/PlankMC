//! Animal goals (M11a design §5 GL, A5): `PanicGoal`, `BreedGoal`, `TemptGoal` and
//! `FollowParentGoal`.

use plank_types::{BlockPos, Vec3};

use super::target::{EntityClass, dist_sqr, inflate};
use super::{Flags, GoalKind, LOOK, MOVE, adjusted_tick_delay, reduced_tick_delay};
use crate::entity::ai::brain::behaviors::panic::PanicCauses;
use crate::entity::ai::brain::memory::MemoryId;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts, MobAi, random_pos};
use crate::entity::mob::{MobCtx, breeding};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{Decision, EntityTarget, TargetReason};

/// `PathfinderMob.isPanicking()` of a mob whose AI is `ai`: its brain's `IS_PANICKING`
/// memory, else a running `PanicGoal`.
pub fn is_panicking(ai: &MobAi) -> bool {
    if let Some(brain) = &ai.brain
        && brain.memories.get(MemoryId::IsPanicking).is_some()
    {
        return true;
    }
    ai.goals
        .running()
        .any(|(_, goal)| matches!(goal, GoalKind::Panic(_)))
}

/// Whether the mob `id` (another mob, its AI attached) is panicking; false when it has no AI.
fn other_is_panicking(mob: &mut MobCtx<'_>, id: i32) -> bool {
    mob.with_other_ai(id, |ai, _| is_panicking(ai))
        .unwrap_or(false)
}

/// `PanicGoal`: runs away after damage of the mob's panic tag
/// (`#minecraft:panic_causes` unless the mob names another), toward water when burning.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PanicGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `posX`, `posY`, `posZ`.
    pub pos: Vec3,
    /// `isRunning`.
    pub running: bool,
    /// The damage types the mob flees from.
    pub causes: PanicCauses,
    /// A baby flees from every panic cause, whatever `causes` says (the polar bear).
    pub young_flee_from_all: bool,
}

impl PanicGoal {
    /// `new PanicGoal(mob, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            pos: Vec3::ZERO,
            running: false,
            causes: PanicCauses::All,
            young_flee_from_all: false,
        }
    }

    /// The same goal fleeing only from environmental damage.
    #[must_use]
    pub fn environmental(mut self) -> Self {
        self.causes = PanicCauses::Environmental;
        self
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PanicGoal"
    }

    /// `shouldPanic`: the last damage source (40 game ticks) is one the mob flees from.
    fn should_panic(&self, cx: &AiCx<'_, '_>) -> bool {
        let now = cx.mob.game_time();
        let mob = cx.mob.mob();
        let causes = if self.young_flee_from_all && mob.is_baby() {
            PanicCauses::All
        } else {
            self.causes
        };
        mob.living
            .last_damage
            .as_ref()
            .is_some_and(|(source, stamp)| now - stamp <= 40 && source.is_tagged(causes.tag()))
    }

    /// `canUse`: a panic cause; on fire, the first water block within 5 (manhattan,
    /// vertically 1) when the mob's block has no collision; else `DefaultRandomPos(5, 4)`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !self.should_panic(cx) {
            return false;
        }
        if cx.mob.base().remaining_fire_ticks > 0
            && let Some(water) = look_for_water(cx.mob, 5)
        {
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
        cx.nav.move_to_pos(cx.mob, x, y, z, self.speed);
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

/// `PanicGoal.lookForWater(level, mob, xzDist)`: nothing when the mob's block has a
/// collision shape; else the first position of `findBlocksInBoxByManhattanDistance(pos,
/// xzDist, 1)` holding water.
fn look_for_water(mob: &MobCtx<'_>, xz: i32) -> Option<BlockPos> {
    let origin = mob.base().block_pos();
    let state = mob.world.state(origin);
    let collides = plank_data::physics::state(state)
        .is_some_and(|physics| !physics.collision_shape().is_empty());
    if collides {
        return None;
    }
    manhattan_box(origin, xz, 1)
        .into_iter()
        .find(|pos| crate::fluids::state::fluid_state(mob.world.state(*pos)).is_water())
}

/// `BlockPos.withinBoxByManhattanDistance(origin, reachXZ, reachY, reachXZ)` in its order:
/// shells of growing manhattan distance; in each, `x` ascends within its reach, then `y`
/// within what is left, and `z` takes the rest, `+` first then `-`.
fn manhattan_box(origin: BlockPos, reach_xz: i32, reach_y: i32) -> Vec<BlockPos> {
    let max_depth = reach_xz + reach_y + reach_xz;
    let mut out = Vec::new();
    for depth in 0..=max_depth {
        let max_x = reach_xz.min(depth);
        for x in -max_x..=max_x {
            let max_y = reach_y.min(depth - x.abs());
            for y in -max_y..=max_y {
                let z = depth - x.abs() - y.abs();
                if z <= reach_xz {
                    out.push(BlockPos::new(origin.x + x, origin.y + y, origin.z + z));
                    if z != 0 {
                        out.push(BlockPos::new(origin.x + x, origin.y + y, origin.z - z));
                    }
                }
            }
        }
    }
    out
}

/// `BreedGoal`: an animal in love walks to the nearest free partner of its class and breeds
/// after 60 ticks close to it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BreedGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `partner`.
    pub partner: Option<i32>,
    /// `loveTime`.
    pub love_time: i32,
}

impl BreedGoal {
    /// `new BreedGoal(animal, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            partner: None,
            love_time: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "BreedGoal"
    }

    /// `canUse`: in love, and a free partner.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !breeding::is_in_love(cx.mob.mob()) {
            return false;
        }
        self.partner = Self::free_partner(cx);
        self.partner.is_some()
    }

    /// `getFreePartner`: the animals of the exact class within 8 (box grown by 8, non-combat
    /// conditions without line of sight) that can mate and are not panicking; the nearest
    /// wins, a tie keeps the earlier one.
    fn free_partner(cx: &mut AiCx<'_, '_>) -> Option<i32> {
        let own = cx.mob.mob().species.clone();
        let area = inflate(cx.mob.base().bounding_box(), 8.0, 8.0, 8.0);
        let candidates = cx.mob.living_in(&area, &mut |facts| {
            !facts.is_player
                && crate::entity::mob::kinds::breed_class_matches(
                    &own,
                    &crate::entity::mob::species::Species::for_type(facts.type_id),
                )
        });
        let conditions = TargetingConditions::non_combat()
            .range(8.0)
            .ignore_line_of_sight();
        let me = cx.mob.base().pos;
        let mut best: Option<(f64, i32)> = None;
        for facts in candidates {
            if !conditions.test(cx.mob, Some(&mut *cx.sensing), &facts) {
                continue;
            }
            let EntityRef::Stored(id) = facts.entity else {
                continue;
            };
            if !breeding::can_mate(cx.mob, id) || other_is_panicking(cx.mob, id) {
                continue;
            }
            let dist = dist_sqr(me, facts.pos);
            if best.is_none_or(|(nearest, _)| dist < nearest) {
                best = Some((dist, id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// `canContinueToUse`: the partner alive, in love, not panicking, and love time under
    /// 60.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(partner) = self.partner else {
            return false;
        };
        let Some(facts) = cx.mob.living(EntityRef::Stored(partner)) else {
            return false;
        };
        facts.alive && facts.in_love && self.love_time < 60 && !other_is_panicking(cx.mob, partner)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.partner = None;
        self.love_time = 0;
    }

    /// `tick`: looks at the partner (10, max head pitch), walks to it, and breeds once the
    /// love time reaches `adjustedTickDelay(60)` within 3 blocks.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(partner) = self.partner else {
            return;
        };
        let target = EntityRef::Stored(partner);
        cx.look.set_look_at_entity(cx.mob, target, 10.0, 40.0);
        cx.nav.move_to_entity(cx.mob, target, self.speed);
        self.love_time += 1;
        let close = cx
            .mob
            .living(target)
            .is_some_and(|facts| dist_sqr(cx.mob.base().pos, facts.pos) < 9.0);
        if self.love_time >= adjusted_tick_delay(self.requires_update_every_tick(), 60) && close {
            breeding::spawn_child(cx.mob, partner);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `TemptGoal`: follows the nearest player holding the species' food (`isFood` of the type
/// `food_of`, which is how every reference mob builds its tempt predicate).
#[derive(Debug, Clone, PartialEq)]
pub struct TemptGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// The type whose `isFood` tempts.
    pub food_of: i32,
    /// A single tempting item instead of the type's food (the pig's carrot on a stick).
    pub item: Option<plank_items::ItemId>,
    /// An item tag instead of the type's food (the strider's `#strider_tempt_items`).
    pub tag: Option<&'static str>,
    /// `canScare`.
    pub can_scare: bool,
    /// `stopDistance` (2.5).
    pub stop_distance: f64,
    /// `player`.
    pub player: Option<EntityRef>,
    /// `calmDown`.
    pub calm_down: i32,
    /// `px`, `py`, `pz`.
    pub player_pos: Vec3,
    /// `pRotX`, `pRotY`.
    pub player_rot: (f32, f32),
    /// `isRunning`.
    pub running: bool,
}

impl Default for TemptGoal {
    fn default() -> Self {
        Self::new(1.0, -1, false)
    }
}

/// `Attributes.TEMPT_RANGE`.
const TEMPT_RANGE: &str = "minecraft:tempt_range";

impl TemptGoal {
    /// `new TemptGoal(mob, speed, items, canScare)` with the food of type `food_of`.
    pub fn new(speed: f64, food_of: i32, can_scare: bool) -> Self {
        Self {
            speed,
            food_of,
            item: None,
            tag: None,
            can_scare,
            stop_distance: 2.5,
            player: None,
            calm_down: 0,
            player_pos: Vec3::ZERO,
            player_rot: (0.0, 0.0),
            running: false,
        }
    }

    /// `new TemptGoal(mob, speed, i -> i.is(item), canScare)`: tempted by one item.
    pub fn for_item(speed: f64, item: plank_items::ItemId, can_scare: bool) -> Self {
        Self {
            item: Some(item),
            ..Self::new(speed, -1, can_scare)
        }
    }

    /// `new TemptGoal(mob, speed, i -> i.is(tag), canScare)`: tempted by the items of a tag.
    pub fn for_tag(speed: f64, tag: &'static str, can_scare: bool) -> Self {
        Self {
            tag: Some(tag),
            ..Self::new(speed, -1, can_scare)
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "TemptGoal"
    }

    fn should_follow(&self, facts: &LivingFacts) -> bool {
        facts.hands.iter().any(|item| match (self.item, self.tag) {
            (Some(tempting), _) => *item == tempting,
            (None, Some(tag)) => crate::entity::mob::kinds::cow::item_tagged(*item, tag),
            (None, None) => crate::entity::mob::kinds::is_food(self.food_of, *item),
        })
    }

    /// `canUse`: the calm-down counts down first; else the nearest player within the tempt
    /// range (non-combat, no line of sight) holding the food in either hand, which Paper's
    /// `entity.target` hook (`TEMPT`) may veto or replace.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.calm_down > 0 {
            self.calm_down -= 1;
            return false;
        }
        let range = cx.mob.attribute(TEMPT_RANGE);
        let conditions = TargetingConditions::non_combat()
            .ignore_line_of_sight()
            .range(range);
        let candidates: Vec<LivingFacts> = cx
            .mob
            .world
            .players()
            .iter()
            .map(crate::entity::mob::player_facts)
            .filter(|facts| self.should_follow(facts))
            .collect();
        let from = cx.mob.base().pos;
        let found = super::target::nearest(cx, &candidates, &conditions, from);
        self.player = found.map(|facts| facts.entity);
        if let Some(player) = self.player {
            let entity = cx.mob.id;
            let hooks = cx.mob.hooks();
            let scope = cx.mob.world.context_ref().hook_scope();
            let decision = hooks.ask(|hooks| {
                hooks.entity_target(
                    scope,
                    &EntityTarget {
                        entity,
                        target: Some(player),
                        reason: TargetReason::Tempt,
                    },
                )
            });
            match decision {
                Decision::Allow => {}
                Decision::Cancel => return false,
                Decision::Modify(other) => self.player = other,
            }
        }
        self.player.is_some()
    }

    /// `canContinueToUse`: with `canScare`, a player within 6 blocks that moved or turned
    /// (more than 5°) scares the mob; then `canUse` again.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.can_scare
            && let Some(player) = self.player
            && let Some((pos, rot)) = player_pose(cx.mob, player)
        {
            if dist_sqr(cx.mob.base().pos, pos) < 36.0 {
                if dist_sqr(pos, self.player_pos) > 0.010_000_000_000_000_002 {
                    return false;
                }
                if f64::from((rot.0 - self.player_rot.0).abs()) > 5.0
                    || f64::from((rot.1 - self.player_rot.1).abs()) > 5.0
                {
                    return false;
                }
            } else {
                self.player_pos = pos;
            }
            self.player_rot = rot;
        }
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: remembers the player's position.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Some(facts) = self.player.and_then(|player| cx.mob.living(player)) {
            self.player_pos = facts.pos;
        }
        self.running = true;
    }

    /// `stop`: forgets the player, stops the navigation, calms down for
    /// `reducedTickDelay(100)`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.player = None;
        cx.nav.stop();
        self.calm_down = reduced_tick_delay(100);
        self.running = false;
    }

    /// `tick`: looks at the player (max head yaw + 20, max head pitch), stops within the
    /// stop distance, else walks to the player.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(player) = self.player else {
            return;
        };
        let max_head_yaw = crate::entity::mob::kinds::max_head_yaw(cx.mob.mob());
        cx.look
            .set_look_at_entity(cx.mob, player, max_head_yaw + 20.0, 40.0);
        let close = cx.mob.living(player).is_some_and(|facts| {
            dist_sqr(cx.mob.base().pos, facts.pos) < self.stop_distance * self.stop_distance
        });
        if close {
            cx.nav.stop();
        } else {
            cx.nav.move_to_entity(cx.mob, player, self.speed);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The position and rotation (pitch, yaw) of a player through the port.
fn player_pose(mob: &MobCtx<'_>, player: EntityRef) -> Option<(Vec3, (f32, f32))> {
    let EntityRef::Player(id) = player else {
        let facts = mob.living(player)?;
        return Some((facts.pos, (0.0, 0.0)));
    };
    let living = mob.players.living(id)?;
    Some((living.feet, (living.pitch, living.yaw)))
}

/// `FollowParentGoal`: a baby follows the nearest adult of its class.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FollowParentGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `parent`.
    pub parent: Option<i32>,
    /// `timeToRecalcPath`.
    pub time_to_recalc_path: i32,
}

impl FollowParentGoal {
    /// `new FollowParentGoal(animal, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            parent: None,
            time_to_recalc_path: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "FollowParentGoal"
    }

    /// `canUse`: a baby; the nearest adult of the class in the box (±8, ±4, ±8); a later
    /// candidate at the same distance wins; not when closer than 3.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if breeding::age(cx.mob.mob()) >= 0 {
            return false;
        }
        let family = EntityClass::of_type(cx.mob.type_id());
        let search_box = inflate(cx.mob.base().bounding_box(), 8.0, 4.0, 8.0);
        let my_feet = cx.mob.base().pos;
        let neighbours = cx.mob.living_in(&search_box, &mut |candidate| {
            !candidate.is_player && family.matches(candidate.type_id)
        });
        // The nearest adult wins; a later candidate at the same gap replaces an
        // earlier one, so the comparison keeps the equal case.
        let mut nearest: Option<(f64, i32)> = None;
        for neighbour in neighbours {
            let EntityRef::Stored(candidate_id) = neighbour.entity else {
                continue;
            };
            if age_of(cx.mob, candidate_id) < 0 {
                continue;
            }
            let gap_sq = dist_sqr(my_feet, neighbour.pos);
            if nearest.is_none_or(|(best_gap, _)| gap_sq <= best_gap) {
                nearest = Some((gap_sq, candidate_id));
            }
        }
        let Some((nearest_gap, chosen_parent)) = nearest else {
            return false;
        };
        if nearest_gap < 9.0 {
            return false;
        }
        self.parent = Some(chosen_parent);
        true
    }

    /// `canContinueToUse`: still a baby, the parent alive, between 3 and 16 blocks away.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if breeding::age(cx.mob.mob()) >= 0 {
            return false;
        }
        let Some(facts) = self
            .parent
            .and_then(|parent| cx.mob.living(EntityRef::Stored(parent)))
        else {
            return false;
        };
        if !facts.alive {
            return false;
        }
        let dist = dist_sqr(cx.mob.base().pos, facts.pos);
        (9.0..=256.0).contains(&dist)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.time_to_recalc_path = 0;
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.parent = None;
    }

    /// `tick`: every `adjustedTickDelay(10)` full ticks, walks to the parent.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.time_to_recalc_path -= 1;
        if self.time_to_recalc_path <= 0 {
            self.time_to_recalc_path = adjusted_tick_delay(self.requires_update_every_tick(), 10);
            if let Some(parent) = self.parent {
                cx.nav
                    .move_to_entity(cx.mob, EntityRef::Stored(parent), self.speed);
            }
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `getAge()` of the stored mob `id` (0 for a mob without an age).
fn age_of(mob: &MobCtx<'_>, id: i32) -> i32 {
    match mob.world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(other)) => breeding::age(other),
        _ => 0,
    }
}

#[cfg(test)]
#[path = "animal_tests.rs"]
mod tests;
