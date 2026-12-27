//! Tamable animal goals (M11d WF): [`FollowOwnerGoal`], [`SitWhenOrderedToGoal`] and
//! [`BegGoal`], shared by the pets.
//!
//! The goals read and write the tame state through [`tame_data`] / [`tame_data_mut`], which
//! knows the species embedding the shared [`TameData`]; a later tamable kind adds its arm
//! there.

use super::{Flags, JUMP, LOOK, MOVE, TARGET, adjusted_tick_delay};
use crate::combat::harm::may_harm_player;
use crate::entity::EntityRef;
use crate::entity::ai::goal::target::{TargetBase, dist_sqr};
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::data::DataValue;
use crate::entity::mob::kinds::abstract_horse::{HorseData, with_horse};
use crate::entity::mob::species::Species;
use crate::entity::mob::tame::TameData;
use crate::entity::mob::{Mob, MobCtx};
use crate::hooks::TargetReason;

/// The tame state of `mob`, when its species embeds the shared [`TameData`].
pub fn tame_data(mob: &Mob) -> Option<&TameData> {
    match &mob.species {
        Species::Wolf(wolf) => Some(&wolf.tame),
        // M11d CT: the cat embeds the shared tamable base.
        Species::Cat(cat) => Some(&cat.tame),
        // M11d PR: the parrot embeds it too.
        Species::Parrot(parrot) => Some(&parrot.tame),
        _ => None,
    }
}

/// The tame state of `mob`, mutable.
pub fn tame_data_mut(mob: &mut Mob) -> Option<&mut TameData> {
    match &mut mob.species {
        Species::Wolf(wolf) => Some(&mut wolf.tame),
        // M11d CT.
        Species::Cat(cat) => Some(&mut cat.tame),
        // M11d PR.
        Species::Parrot(parrot) => Some(&mut parrot.tame),
        _ => None,
    }
}

/// `canFlyToOwner`: the parrot flies to its owner over leaves.
pub fn can_fly_to_owner(species: &Species) -> bool {
    matches!(species, Species::Parrot(_))
}

/// `TamableAnimal.getOwner()` as a goal sees it: the loaded owner entity.
fn owner_of(mob: &MobCtx<'_>) -> Option<EntityRef> {
    tame_data(mob.mob())?.owner_entity(mob)
}

/// `TamableAnimal.unableToMoveToOwner()` of the mob in `cx`.
fn unable_to_move(cx: &AiCx<'_, '_>) -> bool {
    tame_data(cx.mob.mob()).is_some_and(|data| data.unable_to_move_to_owner(cx.mob))
}

/// `FollowOwnerGoal`: an owned pet follows its owner, teleporting when far away.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FollowOwnerGoal {
    /// `owner`.
    pub owner: Option<EntityRef>,
    /// `speedModifier`.
    pub speed: f64,
    /// `timeToRecalcPath`.
    pub time_to_recalc_path: i32,
    /// `stopDistance`.
    pub stop_distance: f32,
    /// `startDistance`.
    pub start_distance: f32,
}

impl FollowOwnerGoal {
    /// `new FollowOwnerGoal(tamable, speed, startDistance, stopDistance)`.
    pub fn new(speed: f64, start_distance: f32, stop_distance: f32) -> Self {
        Self {
            owner: None,
            speed,
            time_to_recalc_path: 0,
            stop_distance,
            start_distance,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "FollowOwnerGoal"
    }

    /// `canUse`: an owner, able to move to it, at least the start distance away.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(owner) = owner_of(cx.mob) else {
            return false;
        };
        if unable_to_move(cx) {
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

    /// `canContinueToUse`: the path is not done, still able to move, beyond the stop distance.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if cx.nav.is_done() {
            return false;
        }
        if unable_to_move(cx) {
            return false;
        }
        let Some(owner) = self.owner else {
            return false;
        };
        let Some(facts) = cx.mob.living(owner) else {
            return false;
        };
        dist_sqr(cx.mob.base().pos, facts.pos)
            > f64::from(self.stop_distance) * f64::from(self.stop_distance)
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
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.owner = None;
        cx.nav.stop();
    }

    /// `tick`: looks at the owner, and every ten ticks either teleports to it or walks to
    /// it.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        // The refresh interval never changes; it is worked out up front
        // and stored below when the countdown next expires.
        let refresh_wait = adjusted_tick_delay(false, 10);
        // The separation test runs before the look step: a pet that is
        // about to be brought to its owner does not turn to watch it.
        let owner_out_of_range =
            tame_data(cx.mob.mob()).is_some_and(|pet| pet.should_try_teleport_to_owner(cx.mob));
        if !owner_out_of_range && let Some(owner) = self.owner {
            let pitch_cap = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
            cx.look.set_look_at_entity(cx.mob, owner, 10.0, pitch_cap);
        }
        // The recalculation countdown runs down every tick, look or not.
        self.time_to_recalc_path -= 1;
        if self.time_to_recalc_path > 0 {
            return;
        }
        self.time_to_recalc_path = refresh_wait;
        if owner_out_of_range && let Some(owner_data) = tame_data(cx.mob.mob()).cloned() {
            let winged = can_fly_to_owner(&cx.mob.mob().species);
            owner_data.teleport_to_owner_with(cx.mob, winged);
        } else if !owner_out_of_range && let Some(owner) = self.owner {
            cx.nav.move_to_entity(cx.mob, owner, self.speed);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `SitWhenOrderedToGoal`: an ordered (or ownerless tamed) pet sits and stays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SitWhenOrderedToGoal;

impl SitWhenOrderedToGoal {
    /// `new SitWhenOrderedToGoal(tamable)`.
    pub fn new() -> Self {
        Self
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        JUMP | MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "SitWhenOrderedToGoal"
    }

    /// `canUse`: ordered to sit (or tame with no loaded owner), not in water, on the ground.
    /// An ordered pet stays up while its player owner is within 12 blocks and was recently
    /// hurt by something.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = tame_data(cx.mob.mob()) else {
            return false;
        };
        let ordered = data.sitting;
        if !ordered && !data.tame {
            return false;
        }
        if cx.mob.base().physics.in_water || !cx.mob.base().on_ground {
            return false;
        }
        let Some(owner) = owner_of(cx.mob) else {
            return true;
        };
        let pos = cx.mob.base().pos;
        let guards_owner = owner_living(cx, owner).is_some_and(|living| {
            living.last_hurt_by.is_some() && dist_sqr(pos, living.feet) < 144.0
        });
        ordered && !guards_owner
    }

    /// `canContinueToUse`: still ordered to sit.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        tame_data(cx.mob.mob()).is_some_and(|data| data.sitting)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the navigation stops and the sitting pose is set.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
        set_sitting_pose(cx.mob, true);
    }

    /// `stop`: the sitting pose is cleared.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set_sitting_pose(cx.mob, false);
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// Sets `setInSittingPose` on the mob's species data (the synched flag follows).
fn set_sitting_pose(mob: &mut MobCtx<'_>, value: bool) {
    let type_id = mob.type_id();
    let (wolf, cat, parrot) = match &mut mob.mob_mut().species {
        Species::Wolf(wolf) => {
            wolf.sitting_pose = value;
            (Some(wolf.clone()), None, None)
        }
        // M11d CT.
        Species::Cat(cat) => {
            cat.in_sitting_pose = value;
            (None, Some(cat.clone()), None)
        }
        // M11d PR.
        Species::Parrot(parrot) => {
            parrot.sitting_pose = value;
            (None, None, Some(parrot.clone()))
        }
        _ => return,
    };
    if let Some(wolf) = wolf {
        crate::entity::mob::kinds::wolf::sync_data(type_id, &wolf, &mut mob.base_mut().data);
    } else if let Some(cat) = cat {
        crate::entity::mob::kinds::cat::sync_data(type_id, &cat, &mut mob.base_mut().data);
    } else if let Some(parrot) = parrot {
        crate::entity::mob::kinds::parrot::sync_data(type_id, &parrot, &mut mob.base_mut().data);
    }
}

/// `BegGoal`: a wolf looks at a nearby player holding a bone or its food.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BegGoal {
    /// `player`: the entity id being begged from.
    pub player: Option<i32>,
    /// `lookDistance`.
    pub look_distance: f32,
    /// `lookTime`.
    pub look_time: i32,
}

impl BegGoal {
    /// `new BegGoal(wolf, lookDistance)`.
    pub fn new(look_distance: f32) -> Self {
        Self {
            player: None,
            look_distance,
            look_time: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "BegGoal"
    }

    /// `canUse`: the nearest player within the look distance holds a bone or the wolf's food.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let from = cx.mob.base().pos;
        let distance = f64::from(self.look_distance);
        let player = cx.mob.nearest_player(from, distance, &mut |facts| {
            !facts.spectator && holds_interesting(facts)
        });
        let Some(player) = player else {
            return false;
        };
        let EntityRef::Player(id) = player.entity else {
            return false;
        };
        self.player = Some(id);
        true
    }

    /// `canContinueToUse`: the player alive, within the distance, and still interesting.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(id) = self.player else {
            return false;
        };
        let Some(facts) = cx.mob.living(EntityRef::Player(id)) else {
            return false;
        };
        if !facts.alive {
            return false;
        }
        if dist_sqr(cx.mob.base().pos, facts.pos)
            > f64::from(self.look_distance) * f64::from(self.look_distance)
        {
            return false;
        }
        self.look_time > 0 && holds_interesting(&facts)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the interested flag is set and a 40 to 79 tick look drawn from `E`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set_interested(cx.mob, true);
        self.look_time = adjusted_tick_delay(false, 40 + cx.mob.e().next_int(40));
    }

    /// `stop`: the interested flag is cleared.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set_interested(cx.mob, false);
        self.player = None;
    }

    /// `tick`: looks at the player and counts the look down.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(id) = self.player else {
            return;
        };
        let max_pitch = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
        cx.look
            .set_look_at_entity(cx.mob, EntityRef::Player(id), 10.0, max_pitch);
        self.look_time -= 1;
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Wolf.isFood`/bone in either hand of the player facts.
fn holds_interesting(facts: &LivingFacts) -> bool {
    facts.hands.iter().any(|item| {
        item.name() == "minecraft:bone"
            || plank_data::tags::static_tag("minecraft:item", "minecraft:wolf_food")
                .is_some_and(|tag| tag.contains(u32::from(item.raw())))
    })
}

/// `Wolf.setIsInterested` on the synched flag.
fn set_interested(mob: &mut MobCtx<'_>, value: bool) {
    let type_id = mob.type_id();
    let Some(slot) = index_of(type_id, "DATA_INTERESTED_ID") else {
        return;
    };
    if value {
        mob.base_mut()
            .data
            .set_typed(type_id, slot, DataValue::Boolean(true));
    } else {
        mob.base_mut().data.reset(slot);
    }
}

/// The synched slot of the accessor `name`.
fn index_of(type_id: i32, name: &str) -> Option<u8> {
    crate::entity::data::index(type_id, name)
}

/// The owner's living snapshot from the player port, when the owner is a player.
fn owner_living(
    cx: &AiCx<'_, '_>,
    owner: EntityRef,
) -> Option<crate::entity::players::PlayerLiving> {
    match owner {
        EntityRef::Player(id) => cx.mob.players.living(id),
        EntityRef::Stored(_) => None,
    }
}

/// `OwnerHurtByTargetGoal`: the pet attacks whoever hurt its owner.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnerHurtByTargetGoal {
    /// The shared target rules.
    pub base: TargetBase,
    /// `ownerLastHurtBy`.
    pub owner_last_hurt_by: Option<EntityRef>,
    /// `timestamp`: the owner hurt-by stamp acted on.
    pub timestamp: i32,
}

impl OwnerHurtByTargetGoal {
    /// `new OwnerHurtByTargetGoal(tamable)`.
    pub fn new() -> Self {
        Self {
            base: TargetBase::new(false, false),
            ..Self::default()
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "OwnerHurtByTargetGoal"
    }

    /// `canUse`: a tamed, not sitting pet whose player owner was hurt by something it may
    /// attack and wants to. The owner's damage source tag (`#no_wolf_retaliation`) is not
    /// carried by the port.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = tame_data(cx.mob.mob()) else {
            return false;
        };
        if !data.tame || data.sitting {
            return false;
        }
        let Some(owner) = data.owner_entity(cx.mob) else {
            return false;
        };
        let Some(living) = owner_living(cx, owner) else {
            return false;
        };
        let Some((target, timestamp)) = living.last_hurt_by else {
            return false;
        };
        if timestamp == self.timestamp {
            return false;
        }
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if !self
            .base
            .can_attack(cx, &facts, &TargetingConditions::default())
        {
            return false;
        }
        if !wants_to_attack(cx.mob, &facts, owner) {
            return false;
        }
        self.owner_last_hurt_by = Some(target);
        true
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.base.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the attacker becomes the target and its stamp is remembered.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.mob
            .set_target(self.owner_last_hurt_by, TargetReason::Unknown);
        if let Some(data) = tame_data(cx.mob.mob())
            && let Some(owner) = data.owner_entity(cx.mob)
            && let Some(living) = owner_living(cx, owner)
        {
            self.timestamp = living.last_hurt_by.map_or(0, |(_, stamp)| stamp);
        }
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

/// `OwnerHurtTargetGoal`: the pet attacks whoever its owner attacked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnerHurtTargetGoal {
    /// The shared target rules.
    pub base: TargetBase,
    /// `ownerLastHurt`.
    pub owner_last_hurt: Option<EntityRef>,
    /// `timestamp`: the owner hurt stamp acted on.
    pub timestamp: i32,
}

impl OwnerHurtTargetGoal {
    /// `new OwnerHurtTargetGoal(tamable)`.
    pub fn new() -> Self {
        Self {
            base: TargetBase::new(false, false),
            ..Self::default()
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "OwnerHurtTargetGoal"
    }

    /// `canUse`: a tamed, not sitting pet whose player owner last hurt something it may
    /// attack and wants to.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = tame_data(cx.mob.mob()) else {
            return false;
        };
        if !data.tame || data.sitting {
            return false;
        }
        let Some(owner) = data.owner_entity(cx.mob) else {
            return false;
        };
        let Some(living) = owner_living(cx, owner) else {
            return false;
        };
        let Some((target, timestamp)) = living.last_hurt else {
            return false;
        };
        if timestamp == self.timestamp {
            return false;
        }
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if !self
            .base
            .can_attack(cx, &facts, &TargetingConditions::default())
        {
            return false;
        }
        if !wants_to_attack(cx.mob, &facts, owner) {
            return false;
        }
        self.owner_last_hurt = Some(target);
        true
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.base.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the victim becomes the target and its stamp is remembered.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.mob
            .set_target(self.owner_last_hurt, TargetReason::OwnerAttackedTarget);
        if let Some(data) = tame_data(cx.mob.mob())
            && let Some(owner) = data.owner_entity(cx.mob)
            && let Some(living) = owner_living(cx, owner)
        {
            self.timestamp = living.last_hurt.map_or(0, |(_, stamp)| stamp);
        }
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

/// `TamableAnimal.wantsToAttack(target, owner)` of the wolf (the only pet with these goals):
/// never a creeper, ghast or armor stand; another wolf only when untamed or owned by someone else; a
/// player other than the owner, but none that an owning player may not harm
/// ([`may_harm_player`]);
/// never a tamed horse or a tamed tamable animal.
fn wants_to_attack(cx: &MobCtx<'_>, target: &LivingFacts, owner: EntityRef) -> bool {
    let name = crate::entity::types::type_name(target.type_id);
    if matches!(
        name,
        Some("minecraft:creeper" | "minecraft:ghast" | "minecraft:armor_stand")
    ) {
        return false;
    }
    if target.is_player {
        // The owner is never attacked (`TamableAnimal.canAttack`).
        let allowed = match (owner, target.entity) {
            (EntityRef::Player(owner), EntityRef::Player(prey)) => {
                may_harm_player(&*cx.world, owner, prey)
            }
            _ => true,
        };
        return allowed && owner != target.entity;
    }
    let EntityRef::Stored(id) = target.entity else {
        return true;
    };
    let Some(entity) = cx.world.context_ref().entities.get(id) else {
        return true;
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return true;
    };
    match &mob.species {
        // Another wolf: only an untamed one or one of another owner.
        Species::Wolf(wolf) => {
            !wolf.tame.tame || wolf.tame.owner != crate::entity::mob::anger::uuid_of(cx, owner)
        }
        _ => !is_tamed(mob),
    }
}

/// A tamed tamable animal or a tamed mount of the horse family; a camel always counts as
/// tamed.
fn is_tamed(mob: &Mob) -> bool {
    if let Some(data) = tame_data(mob) {
        return data.tame;
    }
    if let Some(base) = mob.species.nautilus_base() {
        return base.tame.tame;
    }
    matches!(mob.species, Species::Camel(_) | Species::CamelHusk(_))
        || with_horse(mob, HorseData::is_tamed) == Some(true)
}

/// `NonTameRandomTargetGoal`: a random target only while the pet is not tamed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NonTameRandomTargetGoal {
    /// The wrapped nearest-attackable target goal.
    pub inner: super::target::NearestAttackableTargetGoal,
}

impl NonTameRandomTargetGoal {
    /// `new NonTameRandomTargetGoal(mob, type, mustSee, subselector)`.
    pub fn new(
        class: super::target::EntityClass,
        must_see: bool,
        selector: super::target::TargetSelector,
    ) -> Self {
        Self {
            inner: super::target::NearestAttackableTargetGoal::new(
                class, 10, must_see, false, selector,
            ),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "NonTameRandomTargetGoal"
    }

    /// `canUse`: an untamed pet, then the wrapped search (which draws its interval roll).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        tame_data(cx.mob.mob()).is_some_and(|data| !data.tame) && self.inner.can_use(cx)
    }

    /// `canContinueToUse`: the search's conditions again, not `TargetGoal`'s rules.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.found_still_matches(cx)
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

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::EntityKind;
    use crate::entity::mob::kinds::abstract_horse::with_horse_mut;
    use crate::entity::players::NoPlayers;
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    /// Whether a wolf of player 7 wants to attack a mob of type `type_name`, tamed or not.
    fn wolf_wants(type_name: &str, tamed: bool) -> bool {
        let mut world = MemoryWorld::new();
        let wolf = world.add_mob("minecraft:wolf", Vec3::new(0.5, 64.0, 0.5));
        let target = world.add_mob(type_name, Vec3::new(2.5, 64.0, 0.5));
        if let Some(entity) = world.context().entities.get_mut(target)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            if let Some(data) = tame_data_mut(mob) {
                data.tame = tamed;
            }
            if let Some(base) = mob.species.nautilus_base_mut() {
                base.tame.tame = tamed;
            }
            with_horse_mut(mob, |horse| horse.set_tamed(tamed));
        }
        let mut players = NoPlayers;
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: wolf,
        };
        let facts = cx
            .living(EntityRef::Stored(target))
            .expect("a living target");
        wants_to_attack(&cx, &facts, EntityRef::Player(7))
    }

    #[test]
    fn a_wolf_leaves_every_tamed_animal_alone() {
        for type_name in [
            "minecraft:cat",
            "minecraft:parrot",
            "minecraft:nautilus",
            "minecraft:zombie_nautilus",
            "minecraft:horse",
            "minecraft:donkey",
            "minecraft:mule",
            "minecraft:skeleton_horse",
            "minecraft:zombie_horse",
            "minecraft:llama",
            "minecraft:trader_llama",
        ] {
            assert!(!wolf_wants(type_name, true), "tamed {type_name}");
            assert!(wolf_wants(type_name, false), "untamed {type_name}");
        }
        // A camel counts as tamed from its spawn.
        for type_name in ["minecraft:camel", "minecraft:camel_husk"] {
            assert!(!wolf_wants(type_name, false), "{type_name}");
        }
        assert!(wolf_wants("minecraft:cow", false));
    }

    /// A wolf goes for a player only when its owner may harm that player
    /// (`Wolf.wantsToAttack`).
    #[test]
    fn a_wolf_leaves_a_player_its_owner_may_not_harm() {
        use crate::combat::harm::settings::{SETTINGS, arrange};
        use crate::world::PlayerFacts;

        for setting in SETTINGS {
            let mut world = MemoryWorld::new();
            let wolf = world.add_mob("minecraft:wolf", Vec3::new(0.5, 64.0, 0.5));
            let (own, other) = arrange(&mut world, setting);
            let mut owner = PlayerFacts::standing(7, Vec3::new(2.5, 64.0, 0.5));
            owner.team = own;
            let mut victim = PlayerFacts::standing(8, Vec3::new(4.5, 64.0, 0.5));
            victim.team = other;
            world.add_player(owner);
            world.add_player(victim);
            let mut players = NoPlayers;
            let cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id: wolf,
            };
            let facts = |id| cx.living(EntityRef::Player(id)).expect("a player");
            assert_eq!(
                wants_to_attack(&cx, &facts(8), EntityRef::Player(7)),
                setting.allowed,
                "{}",
                setting.name
            );
            assert!(
                !wants_to_attack(&cx, &facts(7), EntityRef::Player(7)),
                "never its owner"
            );
        }
    }
}
