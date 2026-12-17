//! The item-based steering of a ridden pig or strider (M11d RD): the carrot and warped
//! fungus on a stick, their boost and its synched time.
//!
//! [`BoostState`] is vanilla `ItemBasedSteering`: the server-side `boosting` flag and elapsed
//! `boost_time`, plus the synched total (`DATA_BOOST_TIME`). A boost starts from the item use
//! ([`use_on_a_stick`]): one draw from the entity random `E` for `140 + nextInt(841)`, then the
//! speed factor `1 + 1.15 sin(elapsed / total · π)` while it runs. The state lives in the
//! steering species' data ([`boost_state`]): the pig and the strider.
//!
//! The controlling-passenger gate is here too ([`player_controls`]): a saddled pig is only
//! controlled while its rider holds a carrot on a stick, a saddled strider while it holds a
//! warped fungus on a stick; a camel only needs its saddle.

use plank_items::{ComponentType, ItemId, ItemStack};

use super::Mob;
use super::saddle;
use super::species::Species;
use crate::entity::EntityKind;
use crate::entity::players::PlayerPort;
use crate::inventory::durability::{self, Durability};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `ItemBasedSteering.MIN_BOOST_TIME`.
pub const MIN_BOOST_TIME: i32 = 140;
/// `ItemBasedSteering.MAX_BOOST_TIME`.
pub const MAX_BOOST_TIME: i32 = 700;
/// The 26.3 draw bound: `nextInt` of 841, so the total is 140 to 980.
pub const BOOST_DRAW_BOUND: i32 = 841;
/// The 26.4 draw: `nextIntBetweenInclusive(140, 700)` is `nextInt(561) + 140`.
pub const BOOST_DRAW_RANGE_26_4: i32 = MAX_BOOST_TIME - MIN_BOOST_TIME + 1;
/// `FoodOnAStickItem`'s durability per boost.
pub const BOOST_USE_DAMAGE: i32 = 7;
/// The pig's steering item.
pub const CARROT_ON_A_STICK: &str = "minecraft:carrot_on_a_stick";
/// The strider's steering item.
pub const WARPED_FUNGUS_ON_A_STICK: &str = "minecraft:warped_fungus_on_a_stick";

/// `ItemBasedSteering`: the boost of a mob steered by an on-a-stick item. The two counters are
/// not saved; the total is the synched `DATA_BOOST_TIME`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BoostState {
    /// `boosting`.
    pub boosting: bool,
    /// `boostTime`: ticks since the boost began.
    pub boost_time: i32,
    /// The synched total (`DATA_BOOST_TIME`): `140 + nextInt(841)` at the start.
    pub boost_time_total: i32,
}

impl BoostState {
    /// `ItemBasedSteering.boost(random)`: refused while a boost runs; otherwise starts one
    /// with `random.nextInt(841) + 140` in 26.3 or `nextIntBetweenInclusive(140, 700)` in 26.4,
    /// and returns true.
    pub fn boost(&mut self, random: &mut JavaRandom) -> bool {
        if self.boosting {
            return false;
        }
        self.boosting = true;
        self.boost_time = 0;
        let bound = if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            BOOST_DRAW_RANGE_26_4
        } else {
            BOOST_DRAW_BOUND
        };
        self.boost_time_total = random.next_int(bound) + MIN_BOOST_TIME;
        true
    }

    /// `ItemBasedSteering.tickBoost`: one tick of the boost; it stops once the elapsed time
    /// has passed the total (the comparison is on the value before the increment).
    pub fn tick(&mut self) {
        if self.boosting {
            let previous = self.boost_time;
            self.boost_time += 1;
            if previous > self.boost_time_total {
                self.boosting = false;
                // 26.4 clears the synched total (`setBoostTimeTotal(0)`).
                if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
                    self.boost_time_total = 0;
                }
            }
        }
    }

    /// `ItemBasedSteering.boostFactor`: `1 + 1.15 sin(elapsed / total · π)` while boosting,
    /// with vanilla's `Mth.sin` table.
    #[allow(clippy::cast_precision_loss, reason = "the boost counters are small")]
    pub fn factor(&self) -> f32 {
        if !self.boosting {
            return 1.0;
        }
        let ratio = self.boost_time as f32 / self.boost_time_total as f32;
        let angle = ratio * std::f32::consts::PI;
        1.0 + 1.15 * crate::interaction::place_context::mth_sin(f64::from(angle))
    }
}

/// `ItemBasedSteering.save`: the `item_based_steering` child (26.4; 26.3 saves nothing).
pub fn save(state: &BoostState, out: &mut plank_nbt::Compound) {
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        return;
    }
    let child = out.compound_entry("item_based_steering");
    child.insert("boosting", state.boosting);
    child.insert("boost_time", state.boost_time);
    child.insert("boost_time_total", state.boost_time_total);
}

/// `ItemBasedSteering.load`: reads the `item_based_steering` child (26.4); a non-boosting
/// state keeps a zero total, as vanilla does.
pub fn load(state: &mut BoostState, nbt: &plank_nbt::Compound) {
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        return;
    }
    let child = nbt
        .compound("item_based_steering")
        .cloned()
        .unwrap_or_default();
    state.boosting = child.boolean("boosting").unwrap_or(false);
    state.boost_time = child.int("boost_time").unwrap_or(0);
    state.boost_time_total = if state.boosting {
        child.int("boost_time_total").unwrap_or(0)
    } else {
        0
    };
}

/// The boost state of `mob` when its species is steered by an on-a-stick item (the pig and
/// the strider).
pub fn boost_state(mob: &Mob) -> Option<&BoostState> {
    match &mob.species {
        Species::Pig(data) => Some(&data.boost),
        Species::Strider(data) => Some(&data.boost),
        _ => None,
    }
}

/// The boost state of `mob`, mutable.
pub fn boost_state_mut(mob: &mut Mob) -> Option<&mut BoostState> {
    match &mut mob.species {
        Species::Pig(data) => Some(&mut data.boost),
        Species::Strider(data) => Some(&mut data.boost),
        _ => None,
    }
}

/// `tickBoost` of the stored `mob`: one tick of its boost, if it has one.
pub fn tick_boost(mob: &mut Mob) {
    if let Some(state) = boost_state_mut(mob) {
        state.tick();
    }
}

/// [`tick_boost`] plus the synched `DATA_BOOST_TIME`: the slot clears when the boost ends.
pub fn tick_boost_synced(cx: &mut super::MobCtx<'_>) {
    tick_boost(cx.mob_mut());
    if boost_state(cx.mob()).is_some_and(|state| !state.boosting)
        && let Some(slot) = crate::entity::data::index(cx.type_id(), "DATA_BOOST_TIME")
    {
        cx.base_mut().data.reset(slot);
    }
}

/// The speed factor of `mob`'s boost (1 without one).
pub fn boost_factor(mob: &Mob) -> f32 {
    boost_state(mob).map_or(1.0, BoostState::factor)
}

/// The on-a-stick item that steers `mob`, if any: the carrot on a stick for a pig, the warped
/// fungus on a stick for a strider.
pub fn steering_item_name(mob: &Mob) -> Option<&'static str> {
    match &mob.species {
        Species::Pig(_) => Some(CARROT_ON_A_STICK),
        Species::Strider(_) => Some(WARPED_FUNGUS_ON_A_STICK),
        _ => None,
    }
}

/// Whether the hands hold the item that steers `mob` (either hand, like vanilla's
/// `isHolding`).
pub fn holds_steering_item(mob: &Mob, hands: &[ItemId]) -> bool {
    steering_item_name(mob).is_some_and(|name| hands.iter().any(|item| item.name() == name))
}

/// The item in `hand` of the level's `player` (the player facts), air when unknown.
pub fn held_item(
    world: &dyn BlockWorld,
    player: i32,
    hand: crate::interaction::place_context::Hand,
) -> ItemId {
    let index = match hand {
        crate::interaction::place_context::Hand::Main => 0,
        crate::interaction::place_context::Hand::Off => 1,
    };
    player_facts(world, player).map_or(ItemId::AIR, |facts| facts.hands[index])
}

/// The facts of the level's `player`, if present.
pub fn player_facts(world: &dyn BlockWorld, player: i32) -> Option<&crate::world::PlayerFacts> {
    world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
}

/// The kind's part of `getControllingPassenger() instanceof Player`:
///
/// * a pig or a strider must be saddled and its rider must hold the steering item;
/// * a camel (or camel husk) must be saddled (the horse base);
/// * every other kind keeps the M11c1 answer, true.
pub fn player_controls(mob: &Mob, hands: &[ItemId]) -> bool {
    match &mob.species {
        Species::Pig(_) | Species::Strider(_) => {
            saddle::is_saddled(mob) && holds_steering_item(mob, hands)
        }
        Species::Camel(_) | Species::CamelHusk(_) => saddle::is_saddled(mob),
        _ => true,
    }
}

/// `FoodOnAStickItem.use`'s game part: when `player` rides a mob it controls and `stack` is
/// that mob's steering item, starts the mob's boost (one `E` draw) and wears `stack` by 7
/// (Unbreaking on the level random `L`; a creative player is spared). A stack that breaks
/// becomes a fishing rod with its components and damage 0. Whether a boost started.
pub fn use_on_a_stick(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
    stack: &mut ItemStack,
    creative: bool,
) -> bool {
    let Some(vehicle) = players.vehicle(player) else {
        return false;
    };
    if crate::entity::riding::controlling_player(world.as_dyn(), &*players, vehicle) != Some(player)
    {
        return false;
    }
    let steered = {
        let Some(entity) = world.context_ref().entities.get(vehicle) else {
            return false;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return false;
        };
        steering_item_name(mob).is_some_and(|name| name == stack.item().name())
    };
    if !steered {
        return false;
    }
    let context = world.context();
    let Some(entity) = context.entities.get_mut(vehicle) else {
        return false;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return false;
    };
    let Some(state) = boost_state_mut(mob) else {
        return false;
    };
    let started = state.boost(&mut context.entity_random);
    if !started {
        return false;
    }
    let total = state.boost_time_total;
    let type_id = entity.base.type_id;
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_BOOST_TIME") {
        entity
            .base
            .data
            .set_typed(type_id, slot, crate::entity::data::DataValue::Int(total));
    }
    let before = stack.clone();
    let broke = durability::hurt_and_break(stack, BOOST_USE_DAMAGE, creative, &mut context.random)
        == Durability::Broke;
    if broke {
        *stack = fishing_rod_from(&before);
    }
    true
}

/// The fishing rod a broken on-a-stick item becomes (`transmuteCopyIgnoreEmpty`): the old
/// components kept, damage reset.
fn fishing_rod_from(old: &ItemStack) -> ItemStack {
    let Some(rod) = ItemId::from_name("minecraft:fishing_rod") else {
        return ItemStack::EMPTY;
    };
    let mut patch = old.patch().clone();
    patch.clear(ComponentType::DAMAGE);
    ItemStack::new(rod, 1, patch)
}

#[cfg(test)]
mod ride_tests;
#[cfg(test)]
mod tests;
