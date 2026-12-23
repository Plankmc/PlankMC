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
//! - **`RaiderOpenDoorGoal`** opens doors only during an active raid.

use super::super::MobCtx;
use super::super::species::RaiderData;
use crate::entity::EntityRef;
use crate::entity::ai::LivingFacts;
use crate::entity::ai::targeting;
use crate::entity::mob::tick::type_tagged;
use crate::village::raid_live::raider_joins;
use crate::village::raid_raider::{RaiderState, nearby_active_raid, raid_of};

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

// =============================================================================================
// M11c1 IP: `Raider` and `PatrollingMonster`, shared by every raider kind
// =============================================================================================

/// `Raid.getOminousBannerInstance`: a white banner with the ominous patterns, its item name,
/// the uncommon rarity and its patterns hidden from the tooltip.
pub fn ominous_banner() -> plank_items::ItemStack {
    const SNBT: &str = concat!(
        "{id:\"minecraft:white_banner\",count:1,components:{",
        "\"minecraft:banner_patterns\":[",
        "{color:\"cyan\",pattern:\"minecraft:rhombus\"},",
        "{color:\"light_gray\",pattern:\"minecraft:stripe_bottom\"},",
        "{color:\"gray\",pattern:\"minecraft:stripe_center\"},",
        "{color:\"light_gray\",pattern:\"minecraft:border\"},",
        "{color:\"black\",pattern:\"minecraft:stripe_middle\"},",
        "{color:\"light_gray\",pattern:\"minecraft:half_horizontal\"},",
        "{color:\"light_gray\",pattern:\"minecraft:circle\"},",
        "{color:\"black\",pattern:\"minecraft:border\"}],",
        "\"minecraft:item_name\":{translate:\"block.minecraft.ominous_banner\"},",
        "\"minecraft:rarity\":\"uncommon\",",
        "\"minecraft:tooltip_display\":{hidden_components:[\"minecraft:banner_patterns\"]}}}"
    );
    match plank_nbt::snbt::parse(SNBT) {
        Ok(plank_nbt::Tag::Compound(compound)) => {
            plank_items::ItemStack::from_nbt(&compound).unwrap_or(plank_items::ItemStack::EMPTY)
        }
        _ => plank_items::ItemStack::EMPTY,
    }
}

/// `Raider.finalizeSpawn` then `PatrollingMonster.finalizeSpawn` (before `Mob`'s part, which
/// the caller runs): `CanJoinRaid` (a naturally spawned witch cannot join), the leader roll
/// `L.nextFloat() < 0.06` for any reason but a patrol or a structure (Plank's `ChunkGen`
/// stands for vanilla's `STRUCTURE`; a raid's `EVENT` does not exist yet), which makes a
/// leader only when the kind can lead; a leader wears the ominous banner on its head, which
/// always drops (chance 2); a patrol spawn patrols.
pub(crate) fn raider_finalize(
    fin: &mut super::super::spawn::Finalize<'_, '_>,
    can_be_leader: bool,
) {
    use crate::hooks::SpawnReason;
    use plank_items::components::equippable::EquipmentSlot;
    let reason = fin.reason;
    let witch = matches!(fin.mob.species, super::super::species::Species::Witch(_));
    let rolls = !matches!(
        reason,
        SpawnReason::Patrol | SpawnReason::ChunkGen | SpawnReason::Raid
    );
    let leader_roll = rolls && fin.l().next_float() < 0.06 && can_be_leader;
    let Some(raider) = fin.mob.species.raider_mut() else {
        return;
    };
    raider.can_join_raid = RaiderState::can_join_from_spawn(witch, reason == SpawnReason::Natural);
    if leader_roll {
        raider.patrol_leader = true;
    }
    let leader = raider.patrol_leader;
    if reason == SpawnReason::Patrol {
        raider.patrolling = true;
    }
    if leader {
        fin.mob
            .mob
            .equipment
            .set(EquipmentSlot::Head, ominous_banner());
        fin.mob.mob.drop_chances.set(EquipmentSlot::Head, 2.0);
    }
}

/// `PatrollingMonster.removeWhenFarAway(distSqr)`: a patrolling raider stays within 128
/// blocks.
pub fn patrolling_stays(species: &super::super::species::Species, dist_sqr: f64) -> bool {
    species
        .raider()
        .is_some_and(|raider| raider.patrolling && dist_sqr <= 16_384.0)
}

/// `PatrollingMonster.checkPatrollingMonsterSpawnRules` (the pillager's registered rule): a
/// block light above 8 refuses, else `checkAnyLightMonsterSpawnRules` (not in peaceful, and a
/// spawner or a valid floor below). No draws.
pub fn patrolling_spawn_rule(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    use crate::hooks::SpawnReason;
    if crate::world::light::block_light(world, pos) > 8
        || world.context_ref().environment.difficulty == 0
    {
        return false;
    }
    if matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner) {
        return true;
    }
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    super::zombie::valid_spawn_floor(world.state(below))
}

/// `Raider.aiStep`'s own part and the `Raider.updateNoActionTime` that follows it
/// (`Monster.aiStep`), both before `LivingEntity.aiStep`. A live raider that may join: without
/// a raid it joins the one nearby on every 20th game tick; in a raid, a player or iron golem
/// target resets its no-action time. Then the no-action time grows by 2. Paper's inactive
/// tick has no part of this.
pub fn raider_ai_step(cx: &mut MobCtx<'_>) {
    join_or_stay(cx);
    if cx.entity().is_some() {
        let body = &mut cx.mob_mut().mob.body;
        body.no_action_time = body.no_action_time.wrapping_add(2);
    }
}

/// The join and the no-action reset of [`raider_ai_step`].
fn join_or_stay(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() || !cx.is_alive() {
        return;
    }
    let Some(state) = cx.mob().species.raider().map(RaiderData::state) else {
        return;
    };
    if !state.can_join_raid {
        return;
    }
    if state.raid.is_some() {
        let target_is_player_or_golem = match cx.target() {
            Some(EntityRef::Player(_)) => true,
            Some(EntityRef::Stored(id)) => {
                cx.world
                    .context_ref()
                    .entities
                    .get(id)
                    .is_some_and(|target| {
                        crate::entity::types::type_id("minecraft:iron_golem")
                            == Some(target.base.type_id)
                    })
            }
            None => false,
        };
        if state.target_resets_no_action(target_is_player_or_golem) {
            cx.mob_mut().mob.body.no_action_time = 0;
        }
        return;
    }
    let game_time = cx.world.game_time();
    if game_time % 20 != 0 {
        return;
    }
    let pos = cx.base().block_pos();
    let nearby = nearby_active_raid(&mut *cx.world, pos);
    let no_action_time = cx.mob().mob.body.no_action_time;
    let Some(raid) = state.nearby_raid_to_join(game_time, nearby, true, no_action_time) else {
        return;
    };
    if let Some(groups) = raid_of(&mut *cx.world, raid).map(|raid| raid.groups_spawned) {
        let _ = raider_joins(&mut *cx.world, raid, groups, cx.id);
    }
}
