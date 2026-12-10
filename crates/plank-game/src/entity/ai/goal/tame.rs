//! Tamable animal goals (M11d WF): [`FollowOwnerGoal`], [`SitWhenOrderedToGoal`] and
//! [`BegGoal`], shared by the pets.
//!
//! The goals read and write the tame state through [`tame_data`] / [`tame_data_mut`], which
//! knows the species embedding the shared [`TameData`]; a later tamable kind adds its arm
//! there.

use super::{Flags, JUMP, LOOK, MOVE, adjusted_tick_delay};
use crate::entity::EntityRef;
use crate::entity::ai::goal::target::dist_sqr;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::data::DataValue;
use crate::entity::mob::species::Species;
use crate::entity::mob::tame::TameData;
use crate::entity::mob::{Mob, MobCtx};

/// The tame state of `mob`, when its species embeds the shared [`TameData`].
pub fn tame_data(mob: &Mob) -> Option<&TameData> {
    match &mob.species {
        Species::Wolf(wolf) => Some(&wolf.tame),
        // M11d CT: the cat embeds the shared tamable base.
        Species::Cat(cat) => Some(&cat.tame),
        _ => None,
    }
}

/// The tame state of `mob`, mutable.
pub fn tame_data_mut(mob: &mut Mob) -> Option<&mut TameData> {
    match &mut mob.species {
        Species::Wolf(wolf) => Some(&mut wolf.tame),
        // M11d CT.
        Species::Cat(cat) => Some(&mut cat.tame),
        _ => None,
    }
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
        let far =
            tame_data(cx.mob.mob()).is_some_and(|data| data.should_try_teleport_to_owner(cx.mob));
        if !far && let Some(owner) = self.owner {
            let max_pitch = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
            cx.look.set_look_at_entity(cx.mob, owner, 10.0, max_pitch);
        }
        self.time_to_recalc_path -= 1;
        if self.time_to_recalc_path > 0 {
            return;
        }
        self.time_to_recalc_path = adjusted_tick_delay(false, 10);
        if far {
            if let Some(data) = tame_data(cx.mob.mob()).cloned() {
                data.teleport_to_owner(cx.mob);
            }
        } else if let Some(owner) = self.owner {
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
    /// The owner's last-hurt memory is not carried by the player port, so it reads as none
    /// (the source then answers the ordered flag).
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
        if owner_of(cx.mob).is_none() {
            return true;
        }
        ordered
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
    let (wolf, cat) = match &mut mob.mob_mut().species {
        Species::Wolf(wolf) => {
            wolf.sitting_pose = value;
            (Some(wolf.clone()), None)
        }
        // M11d CT.
        Species::Cat(cat) => {
            cat.in_sitting_pose = value;
            (None, Some(cat.clone()))
        }
        _ => return,
    };
    if let Some(wolf) = wolf {
        crate::entity::mob::kinds::wolf::sync_data(type_id, &wolf, &mut mob.base_mut().data);
    } else if let Some(cat) = cat {
        crate::entity::mob::kinds::cat::sync_data(type_id, &cat, &mut mob.base_mut().data);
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
