//! The mob crossbow (M11c1 SK, decision L8: implemented): `CrossbowAttackMob` for pillagers
//! (IP) and piglins (PG), through M10b's crossbow code.
//!
//! - **Charging** ([`start_charging`], [`charge_finished`], [`stop_charging`]): the mob starts
//!   using the crossbow in its weapon hand (`startUsingItem`) and sets its "charging crossbow"
//!   metadata (`DATA_IS_CHARGING_CROSSBOW`, the pillager's `IS_CHARGING_CROSSBOW`). The use tick is the
//!   player's (`CrossbowItem.onUseTick`): the loading sounds, then at full charge the
//!   ammunition is drawn (a mob without arrows in its hands takes a fresh arrow, Multishot
//!   three) into `charged_projectiles`, the end sound in the mob's HOSTILE source. Charging
//!   lasts the item's charge duration (25 ticks, Quick Charge 5 fewer per level); the callers'
//!   goals and behaviors release the item once it is reached.
//! - **The shot** ([`perform_crossbow_attack`]): the crossbow in the weapon hand (the main hand
//!   when it holds one, else the off hand) shoots its charged projectiles at the mob's target
//!   (a third of its height up) with the given power and the mob's inaccuracy
//!   (`14 − 4 × difficulty id`), arrows that cannot be picked up, the shoot sound in the HOSTILE
//!   source with the entity random's pitches; then `onCrossbowAttackPerformed` resets the
//!   mob's no-action time. A crossbow that is not charged shoots nothing.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::Vec3;

use super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::data::{DataValue, index};
use crate::interaction::place_context::Hand;
use crate::interaction::shoot::Archer;
use crate::world::events::SoundSource;

/// The crossbow's item name.
pub const CROSSBOW: &str = "minecraft:crossbow";

/// The power pillagers and piglins shoot with (`performCrossbowAttack(this, 1.6F)`).
pub const MOB_CROSSBOW_POWER: f32 = 1.6;

/// The synched flag of the mobs that show their crossbow charging: the piglin's and the
/// pillager's names.
const CHARGING_SLOTS: [&str; 2] = ["DATA_IS_CHARGING_CROSSBOW", "IS_CHARGING_CROSSBOW"];

/// The charging flag's slot of type `type_id`, if it has one.
fn charging_slot(type_id: i32) -> Option<u8> {
    CHARGING_SLOTS.iter().find_map(|name| index(type_id, name))
}

/// `ProjectileUtil.getWeaponHoldingHand(mob, CROSSBOW)`: the main hand when it holds a
/// crossbow, else the off hand.
pub fn weapon_hand(mob: &Mob) -> Hand {
    if mob.mob.equipment.get(EquipmentSlot::Mainhand).item().name() == CROSSBOW {
        Hand::Main
    } else {
        Hand::Off
    }
}

/// The equipment slot of `hand`.
const fn slot(hand: Hand) -> EquipmentSlot {
    match hand {
        Hand::Main => EquipmentSlot::Mainhand,
        Hand::Off => EquipmentSlot::Offhand,
    }
}

/// `isHolding(Items.CROSSBOW)`: either hand holds a crossbow.
pub fn holds_crossbow(mob: &Mob) -> bool {
    [EquipmentSlot::Mainhand, EquipmentSlot::Offhand]
        .iter()
        .any(|slot| mob.mob.equipment.get(*slot).item().name() == CROSSBOW)
}

/// `CrossbowItem.isCharged(stack)`.
pub fn is_charged(stack: &ItemStack) -> bool {
    crate::interaction::item_use::is_charged(stack)
}

/// `CrossbowItem.getChargeDuration(stack)`.
pub fn charge_duration(stack: &ItemStack) -> i32 {
    crate::interaction::shoot::crossbow_charge_duration(stack)
}

/// `setChargingCrossbow(charging)`: the synched flag, when the mob's type has one.
pub fn set_charging(cx: &mut MobCtx<'_>, charging: bool) {
    let type_id = cx.type_id();
    if let Some(slot) = charging_slot(type_id) {
        cx.base_mut()
            .data
            .set_typed(type_id, slot, DataValue::Boolean(charging));
    }
}

/// `isChargingCrossbow`: the synched flag.
pub fn is_charging(cx: &MobCtx<'_>) -> bool {
    charging_slot(cx.type_id())
        .is_some_and(|slot| matches!(cx.base().data.get(slot), Some(DataValue::Boolean(true))))
}

/// `startUsingItem(weaponHand)` then `setChargingCrossbow(true)`.
pub fn start_charging(cx: &mut MobCtx<'_>) {
    let hand = weapon_hand(cx.mob());
    let record = cx.mob_mut();
    let stack = record.mob.equipment.get(slot(hand)).clone();
    let duration = crate::interaction::item_use::use_duration(&stack).unwrap_or(0);
    record.living.use_state.start(hand, stack, duration);
    set_charging(cx, true);
}

/// `getTicksUsingItem() >= getChargeDuration(useItem)`: the crossbow in use is fully drawn.
pub fn charge_finished(cx: &MobCtx<'_>) -> bool {
    let state = &cx.mob().living.use_state;
    if !state.is_using() {
        return false;
    }
    let used =
        crate::interaction::item_use::use_duration(&state.item).unwrap_or(0) - state.remaining;
    used >= charge_duration(&state.item)
}

/// `releaseUsingItem()` then `setChargingCrossbow(false)`: the use ends (the crossbow keeps
/// what the use tick loaded).
pub fn stop_charging(cx: &mut MobCtx<'_>) {
    let id = cx.id;
    super::living::with_living(cx.world, id, |state, ctx| {
        crate::inventory::use_state::release_using_item(state, ctx);
    });
    if cx.entity().is_some() {
        set_charging(cx, false);
    }
}

/// `rangedAttackUncertainty`: `14 − 4 × difficulty id`.
#[allow(clippy::cast_precision_loss, reason = "a small int")]
pub fn uncertainty(difficulty: i32) -> f32 {
    (14 - difficulty * 4) as f32
}

/// `performCrossbowAttack(mob, power)` of the mob in `cx` at `target` (its `getTarget()`), then
/// `onCrossbowAttackPerformed` (no-action time 0). Whether anything was shot.
pub fn perform_crossbow_attack(cx: &mut MobCtx<'_>, target: Option<EntityRef>, power: f32) -> bool {
    let hand = weapon_hand(cx.mob());
    let mut weapon = cx.mob().mob.equipment.get(slot(hand)).clone();
    let shot = weapon.item().name() == CROSSBOW && is_charged(&weapon);
    if shot {
        let aim = target.and_then(|target| cx.living(target)).map(|facts| {
            let height = facts.bounding_box[4] - facts.bounding_box[1];
            Vec3::new(facts.pos.x, facts.pos.y + height / 3.0, facts.pos.z)
        });
        let archer = archer(cx);
        let inaccuracy = uncertainty(cx.environment().difficulty);
        let broke = crate::interaction::shoot::perform_mob_crossbow(
            cx.world,
            &archer,
            &mut weapon,
            (power, inaccuracy),
            aim,
            SoundSource::Hostile,
        );
        if cx.entity().is_some() {
            let stored = if broke { ItemStack::EMPTY } else { weapon };
            cx.mob_mut().mob.equipment.set(slot(hand), stored);
        }
    }
    if cx.entity().is_some() {
        cx.mob_mut().mob.body.no_action_time = 0;
    }
    shot
}

/// The mob as the shooter of M10b's shot.
fn archer(cx: &MobCtx<'_>) -> Archer {
    let base = cx.base();
    Archer {
        entity_id: cx.id,
        uuid: base.uuid,
        feet: base.pos,
        eyes: cx.eye_pos(),
        yaw: base.yaw,
        pitch: base.pitch,
        known_movement: Vec3::ZERO,
        on_ground: base.on_ground,
        infinite: false,
        mob: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    /// The pillager's aiming pose follows the aggressive flag of `DATA_MOB_FLAGS_ID` and the
    /// crossbow-charging flag: clearing either is resent to the clients, so the pose ends.
    #[test]
    fn pillager_aiming_flags_are_resent_when_cleared() {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:pillager", Vec3::new(8.5, 64.0, 8.5));
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        let type_id = cx.type_id();
        let mob_flags = index(type_id, "DATA_MOB_FLAGS_ID").unwrap();
        let charging = charging_slot(type_id).unwrap();
        crate::entity::ai::goal::combat::set_aggressive(&mut cx, true);
        set_charging(&mut cx, true);
        let sent = cx.base_mut().data.pack_dirty_typed(type_id);
        let aggressive = |sent: &[(u8, DataValue)]| {
            sent.iter().find_map(|(i, v)| match v {
                DataValue::Byte(b) if *i == mob_flags => Some(b & 4 != 0),
                _ => None,
            })
        };
        assert_eq!(aggressive(&sent), Some(true));
        assert!(sent.contains(&(charging, DataValue::Boolean(true))));
        crate::entity::ai::goal::combat::set_aggressive(&mut cx, false);
        set_charging(&mut cx, false);
        let sent = cx.base_mut().data.pack_dirty_typed(type_id);
        assert_eq!(aggressive(&sent), Some(false), "{sent:?}");
        assert!(sent.contains(&(charging, DataValue::Boolean(false))));
    }
}
