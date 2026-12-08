//! `AbstractIllager` (M11c1 SK, decision L8: implemented): the base of the pillager, the
//! vindicator, the evoker and the illusioner, shared by IP and IS. `SpellcasterIllager` is
//! IS's ([`super::spellcaster`]); the raider fields are `species::RaiderData`.
//!
//! - **Arm pose** ([`IllagerArmPose`]): the client draws it from the mob's state, so the server
//!   only answers it for the kinds that read it. The base pose is crossed arms; each kind
//!   overrides it from its own state (a pillager's crossbow, a vindicator's aggression, a
//!   spellcaster's spell).
//! - **Allies** ([`considers_as_ally`]): besides `Entity.considersEntityAsAlly`'s rule (the
//!   same team, or a vehicle or passenger link), an entity of `#illager_friends` is an ally
//!   when neither is on a team. Teams are not modelled, so every `#illager_friends` entity is
//!   an ally.
//! - **`canAttack`** ([`can_attack`]): never a baby villager (a villager or a wandering
//!   trader that is a baby), else `Mob.canAttack`.
//! - **`RaiderOpenDoorGoal`** opens doors only during an active raid; raids are not
//!   simulated, so it never starts (its goal is IP's stub, which never starts either).

use super::super::MobCtx;
use crate::entity::ai::LivingFacts;
use crate::entity::ai::targeting;
use crate::entity::mob::tick::type_tagged;

/// `AbstractIllager.IllagerArmPose`, in declaration order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IllagerArmPose {
    /// `CROSSED`: the base pose.
    #[default]
    Crossed,
    /// `ATTACKING`.
    Attacking,
    /// `SPELLCASTING`.
    Spellcasting,
    /// `BOW_AND_ARROW`.
    BowAndArrow,
    /// `CROSSBOW_HOLD`.
    CrossbowHold,
    /// `CROSSBOW_CHARGE`.
    CrossbowCharge,
    /// `CELEBRATING`.
    Celebrating,
    /// `NEUTRAL`.
    Neutral,
}

impl IllagerArmPose {
    /// Every pose, in declaration order.
    pub const ALL: [Self; 8] = [
        Self::Crossed,
        Self::Attacking,
        Self::Spellcasting,
        Self::BowAndArrow,
        Self::CrossbowHold,
        Self::CrossbowCharge,
        Self::Celebrating,
        Self::Neutral,
    ];

    /// The pose's Java name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Crossed => "CROSSED",
            Self::Attacking => "ATTACKING",
            Self::Spellcasting => "SPELLCASTING",
            Self::BowAndArrow => "BOW_AND_ARROW",
            Self::CrossbowHold => "CROSSBOW_HOLD",
            Self::CrossbowCharge => "CROSSBOW_CHARGE",
            Self::Celebrating => "CELEBRATING",
            Self::Neutral => "NEUTRAL",
        }
    }
}

/// `AbstractIllager.getArmPose`: crossed arms (the kinds override it).
pub const fn base_arm_pose() -> IllagerArmPose {
    IllagerArmPose::Crossed
}

/// The entity type tag of an illager's friends.
pub const ILLAGER_FRIENDS: &str = "minecraft:illager_friends";

/// `AbstractIllager.considersEntityAsAlly` for an entity of type `other_type` that is not on
/// the illager's team and is neither its vehicle nor its passenger: an `#illager_friends`
/// type is an ally when neither is on a team (teams are not modelled: never on one).
pub fn considers_as_ally(other_type: i32) -> bool {
    type_tagged(other_type, ILLAGER_FRIENDS)
}

/// Whether `type_id` is an `AbstractVillager` (a villager or a wandering trader).
fn is_abstract_villager(type_id: i32) -> bool {
    matches!(
        crate::entity::types::type_name(type_id),
        Some("minecraft:villager" | "minecraft:wandering_trader")
    )
}

/// `AbstractIllager.canAttack(target)`: never a baby villager, else `Mob.canAttack`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    if is_abstract_villager(target.type_id) && target.baby {
        return false;
    }
    targeting::can_attack(cx, target)
}

/// [`can_attack`] on a difficulty id (the rule without a mob context).
pub fn can_attack_on(difficulty: i32, target: &LivingFacts) -> bool {
    if is_abstract_villager(target.type_id) && target.baby {
        return false;
    }
    targeting::can_attack_on(difficulty, target)
}
