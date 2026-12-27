//! `TargetingConditions` (M11a design §3.3 GS, A3), with the target checks it relies on:
//! `Mob.canAttack` ([`can_attack`]) and `LivingEntity.getVisibilityPercent`
//! ([`visibility_percent`]).
//!
//! Known differences: scoreboard teams do not exist, so `isAlliedTo` is always false;
//! `mob_visibility` is read from the head item's default components.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::registry::HolderSet;

use super::LivingFacts;
use super::sensing::Sensing;
use crate::entity::mob::{MobCtx, kinds};
use crate::entity::{EntityKind, EntityRef};

/// `MIN_VISIBILITY_DISTANCE_FOR_INVISIBLE_TARGET`.
const MIN_VISIBILITY_DISTANCE: f64 = 2.0;

/// `TargetingConditions`.
#[derive(Debug, Clone, Copy)]
pub struct TargetingConditions {
    /// `isCombat`.
    pub combat: bool,
    /// The range, `None` for any (vanilla's `-1`).
    pub range: Option<f64>,
    /// `checkLineOfSight` (cleared by `ignoreLineOfSight`).
    pub check_line_of_sight: bool,
    /// `testInvisible` (cleared by `ignoreInvisibilityTesting`).
    pub test_invisible: bool,
    /// The extra selector.
    pub selector: Option<fn(&LivingFacts) -> bool>,
}

impl Default for TargetingConditions {
    /// `TargetingConditions.DEFAULT`: `forCombat()`.
    fn default() -> Self {
        Self::combat()
    }
}

impl TargetingConditions {
    /// `forCombat()`.
    pub const fn combat() -> Self {
        Self {
            combat: true,
            range: None,
            check_line_of_sight: true,
            test_invisible: true,
            selector: None,
        }
    }

    /// `forNonCombat()`.
    pub const fn non_combat() -> Self {
        Self {
            combat: false,
            ..Self::combat()
        }
    }

    /// `range(range)` (a range of 0 or less means any distance).
    #[must_use]
    pub const fn range(self, range: f64) -> Self {
        Self {
            range: Some(range),
            ..self
        }
    }

    /// `ignoreLineOfSight()`.
    #[must_use]
    pub const fn ignore_line_of_sight(self) -> Self {
        Self {
            check_line_of_sight: false,
            ..self
        }
    }

    /// `ignoreInvisibilityTesting()`.
    #[must_use]
    pub const fn ignore_invisibility_testing(self) -> Self {
        Self {
            test_invisible: false,
            ..self
        }
    }

    /// `selector(predicate)`.
    #[must_use]
    pub const fn selector(self, selector: fn(&LivingFacts) -> bool) -> Self {
        Self {
            selector: Some(selector),
            ..self
        }
    }

    /// `test(level, mob, target)` with the mob as targeter. `sensing` is the mob's cache;
    /// `None` (a targeter that is not a `Mob`'s goal, e.g. a brain sensor without one) skips
    /// the line-of-sight check, as vanilla does for a non-`Mob` targeter.
    pub fn test(
        &self,
        mob: &mut MobCtx<'_>,
        sensing: Option<&mut Sensing>,
        target: &LivingFacts,
    ) -> bool {
        if target.entity == EntityRef::Stored(mob.id) {
            return false;
        }
        if !self.test_facts(mob, target) {
            return false;
        }
        if self.check_line_of_sight
            && let Some(sensing) = sensing
            && !sensing.has_line_of_sight(mob, target.entity)
        {
            return false;
        }
        true
    }

    /// Every check of [`TargetingConditions::test`] but the self check and the line of sight.
    fn test_facts(&self, mob: &MobCtx<'_>, target: &LivingFacts) -> bool {
        if !can_be_seen_by_anyone(target) {
            return false;
        }
        if let Some(selector) = self.selector
            && !selector(target)
        {
            return false;
        }
        // Teams do not exist: `isAlliedTo` is false. The species' own rule decides
        // (`targeter.canAttack`): a golem spares its builder, a tamed wolf its owner.
        if self.combat && !kinds::can_attack(mob, target) {
            return false;
        }
        if let Some(range) = self.range.filter(|range| *range > 0.0) {
            let modifier = if self.test_invisible {
                visibility_percent(mob, target)
            } else {
                1.0
            };
            let allowed = (range * modifier).max(MIN_VISIBILITY_DISTANCE);
            let pos = mob.base().pos;
            let (dx, dy, dz) = (
                target.pos.x - pos.x,
                target.pos.y - pos.y,
                target.pos.z - pos.z,
            );
            if dx * dx + dy * dy + dz * dz > allowed * allowed {
                return false;
            }
        }
        true
    }
}

/// `LivingEntity.canBeSeenByAnyone()`: alive and not a spectator.
pub fn can_be_seen_by_anyone(target: &LivingFacts) -> bool {
    !target.spectator && target.alive
}

/// `LivingEntity.canBeSeenAsEnemy()`, with `Player.canBeSeenAsEnemy`'s ability
/// invulnerability: a creative player (whose abilities are invulnerable) is never an enemy.
pub fn can_be_seen_as_enemy(target: &LivingFacts) -> bool {
    let protected = target.invulnerable || (target.is_player && target.creative);
    !protected && can_be_seen_by_anyone(target)
}

/// `Mob.canAttack(target)`: never a ghast, never a player on peaceful, else
/// `canBeSeenAsEnemy`. The rule without a species' override; whoever asks whether a mob may
/// attack asks [`kinds::can_attack`].
pub fn can_attack(mob: &MobCtx<'_>, target: &LivingFacts) -> bool {
    can_attack_on(mob.environment().difficulty, target)
}

/// [`can_attack`] for a difficulty id.
pub fn can_attack_on(difficulty: i32, target: &LivingFacts) -> bool {
    if crate::entity::types::type_name(target.type_id) == Some("minecraft:ghast") {
        return false;
    }
    if target.is_player && difficulty == 0 {
        return false;
    }
    can_be_seen_as_enemy(target)
}

/// `LivingEntity.getVisibilityPercent(targeter)` of `target` for the mob: 0.8 when sneaking,
/// times `0.7 × max(armour cover, 0.1)` when invisible, times the head item's
/// `mob_visibility` when it names the mob's type; clamped to `[0, 10]`.
pub fn visibility_percent(mob: &MobCtx<'_>, target: &LivingFacts) -> f64 {
    visibility_percent_with(target, armor_cover(mob, target), mob.type_id())
}

/// [`visibility_percent`] with the armour cover and the targeter's type given.
pub fn visibility_percent_with(target: &LivingFacts, armor_cover: f32, targeter_type: i32) -> f64 {
    let mut visibility = 1.0;
    if target.sneaking {
        visibility *= 0.8;
    }
    if target.invisible {
        let cover = armor_cover.max(0.1);
        visibility *= 0.7 * f64::from(cover);
    }
    if let Some(factor) = head_visibility(target, targeter_type) {
        visibility *= f64::from(factor);
    }
    visibility.clamp(0.0, 10.0)
}

/// The `mob_visibility` factor of the target's head item for `targeter_type`, if any.
fn head_visibility(target: &LivingFacts, targeter_type: i32) -> Option<f32> {
    if target.head.raw() == 0 {
        return None;
    }
    let defaults = plank_items::defaults::of(target.head);
    let Some(ComponentValue::MobVisibility(visibility)) =
        defaults.get(ComponentType::MOB_VISIBILITY)
    else {
        return None;
    };
    let targeter = u32::try_from(targeter_type).ok()?;
    let listed = match &visibility.targeting_entity_types {
        HolderSet::Direct(_) => visibility.targeting_entity_types.contains_direct(targeter),
        HolderSet::Tag(tag) => {
            plank_data::tags::registry_tag("minecraft:entity_type", tag.as_str())
                .is_some_and(|tag| tag.contains(targeter))
        }
    };
    listed.then_some(visibility.visibility)
}

/// `getArmorCoverPercentage()`: the share of the four armour slots that hold an item.
fn armor_cover(mob: &MobCtx<'_>, target: &LivingFacts) -> f32 {
    if !target.invisible {
        return 0.0;
    }
    let filled = match target.entity {
        EntityRef::Player(id) => mob
            .world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map_or(0, |player| {
                player.armor.iter().filter(|item| !item.is_air()).count()
            }),
        EntityRef::Stored(id) => match mob.world.context_ref().entities.get(id).map(|e| &e.kind) {
            Some(EntityKind::Mob(other)) => [
                EquipmentSlot::Feet,
                EquipmentSlot::Legs,
                EquipmentSlot::Chest,
                EquipmentSlot::Head,
            ]
            .into_iter()
            .filter(|slot| !other.mob.equipment.get(*slot).is_empty())
            .count(),
            // Another living entity: only its head is in the facts.
            _ => usize::from(!target.head.is_air()),
        },
    };
    #[allow(clippy::cast_precision_loss)] // at most 4
    let cover = filled as f32 / 4.0;
    cover
}

#[cfg(test)]
mod tests;
