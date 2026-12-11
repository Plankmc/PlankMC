//! `LlamaFollowCaravanGoal` (M11d LL): a leashed llama heads a caravan, free llamas join
//! its tail and follow it, up to eight links.
//!
//! The links live in the species data ([`super::LlamaData::caravan_head`] and
//! [`super::LlamaData::caravan_tail`]) as entity ids; they are not saved. A llama whose head
//! dies or whose leash breaks leaves the chain.

use crate::entity::ai::AiCx;
use crate::entity::ai::goal::target::{dist_sqr, inflate};
use crate::entity::ai::goal::{Flags, MOVE};
use crate::entity::{EntityKind, EntityRef};
use crate::world::BlockWorld;

use super::{LlamaData, llama_of, llama_of_mut};

/// `LlamaFollowCaravanGoal.CARAVAN_LIMIT`.
pub const CARAVAN_LIMIT: i32 = 8;

/// The llama's own goals (M11d LL).
#[derive(Debug, Clone, PartialEq)]
pub enum LlamaGoal {
    /// `LlamaFollowCaravanGoal`.
    FollowCaravan(LlamaFollowCaravanGoal),
    /// `LlamaHurtByTargetGoal`.
    HurtBy(super::goals::LlamaHurtByTargetGoal),
    /// `LlamaAttackWolfGoal`.
    AttackWolf(crate::entity::ai::goal::target::NearestAttackableTargetGoal),
    /// `TraderLlamaDefendWanderingTraderGoal`.
    DefendTrader(super::goals::TraderDefendGoal),
}

impl LlamaGoal {
    /// A caravan follower at `speed`.
    pub fn follow_caravan(speed: f64) -> Self {
        Self::FollowCaravan(LlamaFollowCaravanGoal {
            speed,
            dist_check_counter: 0,
        })
    }

    /// `LlamaHurtByTargetGoal`.
    pub fn hurt_by() -> Self {
        Self::HurtBy(super::goals::LlamaHurtByTargetGoal::new())
    }

    /// `TraderLlamaDefendWanderingTraderGoal`.
    pub fn defend_trader() -> Self {
        Self::DefendTrader(super::goals::TraderDefendGoal::new())
    }

    /// `LlamaAttackWolfGoal`: the nearest untamed wolf, at a quarter of the follow range.
    pub fn attack_wolf() -> Self {
        use crate::entity::ai::goal::target::{
            EntityClass, NearestAttackableTargetGoal, TargetSelector,
        };
        Self::AttackWolf(NearestAttackableTargetGoal::new(
            EntityClass::Wolf,
            16,
            false,
            true,
            TargetSelector::WolfNotTame,
        ))
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::FollowCaravan(_) => MOVE,
            Self::HurtBy(goal) => goal.flags(),
            Self::AttackWolf(goal) => goal.flags(),
            Self::DefendTrader(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::FollowCaravan(_) => "LlamaFollowCaravanGoal",
            Self::HurtBy(goal) => goal.java_name(),
            Self::AttackWolf(_) => "LlamaAttackWolfGoal",
            Self::DefendTrader(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::FollowCaravan(goal) => goal.can_use(cx),
            Self::HurtBy(goal) => goal.can_use(cx),
            Self::AttackWolf(goal) => {
                let scale = 0.25;
                goal.can_use_with_follow_scale(cx, scale)
            }
            Self::DefendTrader(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::FollowCaravan(goal) => goal.can_continue(cx),
            Self::HurtBy(goal) => goal.can_continue(cx),
            Self::AttackWolf(goal) => goal.can_continue(cx),
            Self::DefendTrader(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::FollowCaravan(_) => {}
            Self::HurtBy(goal) => goal.start(cx),
            Self::AttackWolf(goal) => goal.start(cx),
            Self::DefendTrader(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::FollowCaravan(goal) => goal.stop(cx),
            Self::HurtBy(goal) => goal.stop(cx),
            Self::AttackWolf(goal) => goal.stop(cx),
            Self::DefendTrader(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::FollowCaravan(goal) => goal.tick(cx),
            Self::HurtBy(goal) => goal.tick(cx),
            Self::AttackWolf(goal) => goal.tick(cx),
            Self::DefendTrader(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::FollowCaravan(_) => false,
            Self::HurtBy(goal) => goal.requires_update_every_tick(),
            Self::AttackWolf(goal) => goal.requires_update_every_tick(),
            Self::DefendTrader(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `LlamaFollowCaravanGoal`.
#[derive(Debug, Clone, PartialEq)]
pub struct LlamaFollowCaravanGoal {
    /// `speedModifier` (starts at 2.1, grows while far).
    pub speed: f64,
    /// `distCheckCounter`.
    pub dist_check_counter: i32,
}

/// What a candidate llama's links say.
#[derive(Clone, Copy)]
struct Links {
    id: i32,
    dist_sqr: f64,
    in_caravan: bool,
    has_tail: bool,
    leashed: bool,
}

impl Links {
    /// The llama of `mob` at `id`, if it is one.
    fn of(world: &dyn BlockWorld, id: i32) -> Option<Self> {
        let entity = world.context_ref().entities.get(id)?;
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        let data = llama_of(mob)?;
        Some(Self {
            id,
            dist_sqr: 0.0,
            in_caravan: data.in_caravan(),
            has_tail: data.has_caravan_tail(),
            leashed: mob.mob.leash.is_some(),
        })
    }
}

impl LlamaFollowCaravanGoal {
    /// `canUse`: joins the nearest caravan tail, else the nearest leashed llama.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let me = cx.mob.id;
        let leashed = is_leashed(&*cx.mob.world, me);
        let in_caravan = read_llama(&*cx.mob.world, me, LlamaData::in_caravan).unwrap_or(false);
        if leashed || in_caravan {
            return false;
        }
        let area = inflate(cx.mob.base().bounding_box(), 9.0, 4.0, 9.0);
        let pos = cx.mob.base().pos;
        let facts = cx.mob.living_in_of(
            &area,
            &|type_id, is_player| !is_player && is_llama_type(type_id),
            &mut |_| true,
        );
        let world = &*cx.mob.world;
        let candidates: Vec<Links> = facts
            .into_iter()
            .filter_map(|facts| {
                let EntityRef::Stored(id) = facts.entity else {
                    return None;
                };
                let mut links = Links::of(world, id)?;
                if links.id == me {
                    return None;
                }
                links.dist_sqr = dist_sqr(pos, facts.pos);
                Some(links)
            })
            .collect();
        let nearest = |filter: &dyn Fn(&Links) -> bool| {
            candidates
                .iter()
                .filter(|candidate| filter(candidate))
                .fold(None::<(f64, i32)>, |best, candidate| match best {
                    Some((best_dist, _)) if candidate.dist_sqr > best_dist => {
                        Some((best_dist, candidate.id))
                    }
                    _ => Some((candidate.dist_sqr, candidate.id)),
                })
                .map(|(_, id)| id)
        };
        let closest = nearest(&|candidate| candidate.in_caravan && !candidate.has_tail)
            .or_else(|| nearest(&|candidate| candidate.leashed && !candidate.has_tail));
        let Some(closest) = closest else {
            return false;
        };
        let Some(candidate) = candidates.iter().find(|candidate| candidate.id == closest) else {
            return false;
        };
        if candidate.dist_sqr < 4.0 {
            return false;
        }
        if !candidate.leashed && !first_is_leashed(world, closest, 1) {
            return false;
        }
        join_caravan(&mut *cx.mob.world, me, closest);
        true
    }

    /// `canContinueToUse`: the head alive and the chain rooted in a leash; far away speeds up.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let me = cx.mob.id;
        let Some(head) = read_llama(&*cx.mob.world, me, LlamaData::caravan_head).flatten() else {
            return false;
        };
        let Some(head_facts) = cx.mob.living(EntityRef::Stored(head)) else {
            return false;
        };
        if !head_facts.alive || !first_is_leashed(&*cx.mob.world, me, 0) {
            return false;
        }
        let dist = dist_sqr(cx.mob.base().pos, head_facts.pos);
        if dist > 676.0 {
            if self.speed <= 3.0 {
                self.speed *= 1.2;
                self.dist_check_counter = 40;
                return true;
            }
            if self.dist_check_counter == 0 {
                return false;
            }
        }
        if self.dist_check_counter > 0 {
            self.dist_check_counter -= 1;
        }
        true
    }

    /// `stop`: leave the caravan and reset the speed.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let me = cx.mob.id;
        leave(&mut *cx.mob.world, me);
        self.speed = 2.1;
    }

    /// `tick`: walk towards the head, two blocks behind it.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let me = cx.mob.id;
        let Some(head) = read_llama(&*cx.mob.world, me, LlamaData::caravan_head).flatten() else {
            return;
        };
        let Some(head_facts) = cx.mob.living(EntityRef::Stored(head)) else {
            return;
        };
        let pos = cx.mob.base().pos;
        let delta = [
            head_facts.pos.x - pos.x,
            head_facts.pos.y - pos.y,
            head_facts.pos.z - pos.z,
        ];
        let distance = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
        if distance <= 0.0 {
            return;
        }
        let behind = (distance - 2.0).max(0.0) / distance;
        let (x, y, z) = (
            pos.x + delta[0] * behind,
            pos.y + delta[1] * behind,
            pos.z + delta[2] * behind,
        );
        cx.nav.move_to_pos(cx.mob, x, y, z, self.speed);
    }
}

/// Whether `type_id` is a llama or a trader llama.
fn is_llama_type(type_id: i32) -> bool {
    matches!(
        crate::entity::types::type_name(type_id),
        Some("minecraft:llama" | "minecraft:trader_llama")
    )
}

/// Whether the mob `id` is leashed.
fn is_leashed(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| match &entity.kind {
            EntityKind::Mob(mob) => mob.mob.leash.is_some(),
            _ => false,
        })
}

/// `firstIsLeashed`: the chain from `id` reaches a leashed llama within the limit.
fn first_is_leashed(world: &dyn BlockWorld, id: i32, counter: i32) -> bool {
    if counter > CARAVAN_LIMIT {
        return false;
    }
    let Some(head) = read_llama(world, id, LlamaData::caravan_head).flatten() else {
        return false;
    };
    if is_leashed(world, head) {
        return true;
    }
    first_is_leashed(world, head, counter + 1)
}

/// `joinCaravan`: `this.caravanHead = tail; tail.caravanTail = this`.
fn join_caravan(world: &mut dyn BlockWorld, me: i32, tail: i32) {
    with_llama(world, me, |data| data.caravan_head = Some(tail));
    with_llama(world, tail, |data| data.caravan_tail = Some(me));
}

/// `leaveCaravan` for mob `id`, clearing both sides of the links.
pub fn leave(world: &mut dyn BlockWorld, id: i32) {
    let Some((head, tail)) = read_llama(world, id, |data| (data.caravan_head, data.caravan_tail))
    else {
        return;
    };
    if let Some(head) = head {
        with_llama(world, head, |data| data.caravan_tail = None);
    }
    if let Some(tail) = tail {
        with_llama(world, tail, |data| data.caravan_head = None);
    }
    with_llama(world, id, |data| {
        data.caravan_head = None;
        data.caravan_tail = None;
    });
}

/// Reads llama data of `id`.
fn read_llama<R>(world: &dyn BlockWorld, id: i32, f: impl FnOnce(&LlamaData) -> R) -> Option<R> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    llama_of(mob).map(f)
}

/// Writes llama data of `id`.
fn with_llama<R>(
    world: &mut dyn BlockWorld,
    id: i32,
    f: impl FnOnce(&mut LlamaData) -> R,
) -> Option<R> {
    let entity = world.context().entities.get_mut(id)?;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return None;
    };
    llama_of_mut(mob).map(f)
}
