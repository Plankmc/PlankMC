//! `minecraft:chicken` (M11a design §5 CC, A8.3, M3.5): goals, the flapping fall, egg laying,
//! the sound variants; also the gift drops the armadillo shares.
//!
//! **Goals** (insertion order): float 0, panic 1.4 (1), breed 1.0 (2), tempt 1.0 with the
//! chicken's food and no scaring (3), follow parent 1.1 (4), water-avoiding stroll 1.0 (5),
//! look at players within 6 (6), random look around (7). The chicken's water malus is 0 (its
//! navigation profile).
//!
//! **`aiStep`** (after the generic one): the wing state (`flapSpeed` grows by 1.2 in the air
//! and shrinks by 0.3 on the ground, clamped to 0..1; `flapping` jumps back to 1 in the air and
//! decays by 0.9; `flap` advances by `flapping × 2`), the slow fall (a falling chicken in the
//! air keeps 0.6 of its vertical motion), then the egg: a live adult that is not a jockey
//! counts `eggTime` down and at 0 rolls `gameplay/chicken_lay` (the egg of its variant:
//! temperate `egg`, warm `brown_egg`, cold `blue_egg`; the table draws nothing). Each stack is
//! dropped through `spawnAtLocation` with Paper's `entity.drop_item` hook; when the table gave
//! anything, `entity.chicken.egg` plays with a two-draw pitch. Then `eggTime` is drawn again
//! (`nextInt(6000) + 6000`, entity random). Fall damage immunity is the type tag's
//! (`#minecraft:fall_damage_immune`, design D10).
//!
//! Known differences: the game events (`entity_place`) and the flap sound (`isFlapping`,
//! `onFlap`: the fly distance is not tracked for mobs) are not modelled.

use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::{ChickenData, Species};
use super::super::{Mob, MobCtx};
use crate::enchant::condition::block_containing;
use crate::enchant::location::facts_from_world;
use crate::entity::EntityRef;
use crate::entity::ai::MobAi;
use crate::entity::item::{self, DEFAULT_PICKUP_DELAY, SpawnSpec};
use crate::hooks::{Decision, EntityDropItem, ItemRef, Observed};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::loot::eval::EntityRoll;
use crate::util::uuid::insecure_uuid;
use crate::world::game_event::{GameEvent, GameEventContext};

/// `registerGoals` of the chicken (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::cow::farm_animal_goals(ai, type_id, 1.4, 1.0, 1.1);
}

/// The chicken's part of `aiStep` (see the module documentation).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let on_ground = cx.base().on_ground;
    let Species::Chicken(chicken) = &mut cx.mob_mut().species else {
        return;
    };
    flap(chicken, on_ground);
    let motion = cx.base().motion;
    if !on_ground && motion.y < 0.0 {
        cx.base_mut().motion = Vec3::new(motion.x, motion.y * 0.6, motion.z);
    }
    // `isAlive`: not removed (a dying chicken still lays).
    let lays = cx.entity().is_some_and(|e| e.base.is_alive()) && !cx.mob().is_baby();
    let Species::Chicken(chicken) = &mut cx.mob_mut().species else {
        return;
    };
    if !lays || chicken.jockey {
        return;
    }
    chicken.egg_time -= 1;
    if chicken.egg_time > 0 {
        return;
    }
    let egg = egg_of(chicken.variant);
    if drop_gift(cx, "minecraft:gameplay/chicken_lay", Some(egg)) {
        play_with_pitch(cx, "minecraft:entity.chicken.egg");
        // `this.gameEvent(GameEvent.ENTITY_PLACE)`.
        let position = cx.base().pos;
        cx.world.post_game_event(
            GameEvent::ENTITY_PLACE,
            position,
            &GameEventContext::of(EntityRef::Stored(cx.id)),
        );
    }
    let next = cx.e().next_int(6000) + 6000;
    if let Species::Chicken(chicken) = &mut cx.mob_mut().species {
        chicken.egg_time = next;
    }
}

/// The wing state of one `aiStep`.
fn flap(chicken: &mut ChickenData, on_ground: bool) {
    let step = if on_ground { -1.0_f32 } else { 4.0 };
    chicken.flap_speed = (chicken.flap_speed + step * 0.3).clamp(0.0, 1.0);
    if !on_ground && chicken.flapping < 1.0 {
        chicken.flapping = 1.0;
    }
    chicken.flapping *= 0.9;
    chicken.flap += chicken.flapping * 2.0;
}

/// The egg item a chicken of `variant` lays (the alternatives of `gameplay/chicken_lay`).
pub fn egg_of(variant: &str) -> &'static str {
    match variant {
        "minecraft:warm" => "minecraft:brown_egg",
        "minecraft:cold" => "minecraft:blue_egg",
        _ => "minecraft:egg",
    }
}

/// The chicken variant an egg item hatches (its `minecraft:chicken/variant` default
/// component), `None` for other items.
pub fn variant_of_egg(item: ItemId) -> Option<&'static str> {
    match item.name() {
        "minecraft:egg" => Some("minecraft:temperate"),
        "minecraft:brown_egg" => Some("minecraft:warm"),
        "minecraft:blue_egg" => Some("minecraft:cold"),
        _ => None,
    }
}

/// `playSound(sound, 1, (nextFloat − nextFloat) × 0.2 + 1)` at the mob (the pitch drawn from
/// the entity random).
pub(super) fn play_with_pitch(cx: &mut MobCtx<'_>, name: &str) {
    let e = cx.e();
    let pitch = (e.next_float() - e.next_float()) * 0.2 + 1.0;
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 1.0, pitch);
    }
}

/// `dropFromGiftLootTable(table, spawnAtLocation)` (or the entity-interact table of a brush):
/// rolls `table` from its random sequence and drops every stack at the mob; `item` replaces
/// the item of each stack (the chicken's egg by variant). Whether the table gave anything
/// (also when the hook refused a drop).
pub(super) fn drop_gift(cx: &mut MobCtx<'_>, table: &str, item: Option<&str>) -> bool {
    let stacks = gift_stacks(cx, table, item);
    let any = !stacks.is_empty();
    for stack in stacks {
        spawn_at_location(cx, stack);
    }
    any
}

/// The stacks the gift table `table` rolls at the mob (the caller drops them, at the mob or
/// elsewhere); `item` replaces each stack's item. Draws from the table's random.
pub(super) fn gift_stacks(cx: &mut MobCtx<'_>, table: &str, item: Option<&str>) -> Vec<ItemStack> {
    let Some(this) = facts_from_world(cx.world.as_dyn(), EntityRef::Stored(cx.id)) else {
        return Vec::new();
    };
    let origin = block_containing(cx.base().pos);
    let params = EntityRoll {
        this: &this,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
    };
    let mut stacks = crate::loot::entity::roll(cx.world, table, 0, &params, origin, 0.0);
    if let Some(id) = item.and_then(ItemId::from_name) {
        for stack in &mut stacks {
            *stack = ItemStack::new(id, stack.count(), plank_items::ComponentPatch::EMPTY);
        }
    }
    stacks
}

/// `spawnAtLocation(stack)` with Paper's `entity.drop_item` hook: a new item entity at the
/// mob's feet (its id, then its constructor draws from the entity random: UUID, yaw, the
/// default motion; the default pickup delay); a cancel leaves it out of the level, its draws
/// made. Its id once added, with the `ItemDroppedByEntity` post-event.
pub(super) fn spawn_at_location(cx: &mut MobCtx<'_>, stack: ItemStack) -> Option<i32> {
    let pos = cx.base().pos;
    spawn_at(cx, stack, pos)
}

/// [`spawn_at_location`] at `pos` instead of the mob's feet (the cat's morning gift drops in
/// front of its body).
pub(super) fn spawn_at(cx: &mut MobCtx<'_>, stack: ItemStack, pos: Vec3) -> Option<i32> {
    if stack.is_empty() {
        return None;
    }
    let context = cx.world.context();
    let item_id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = insecure_uuid(random);
    let yaw = crate::entity::item::constructor_yaw(random);
    let motion = item::default_motion(random);
    let spec = SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    let event = EntityDropItem {
        entity: cx.id,
        item_entity: item_id,
        item: ItemRef::of(&stack),
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.entity_drop_item(scope, &event)),
        Decision::Cancel
    ) {
        return None;
    }
    let observed = ItemRef::of(&stack);
    let id = crate::entity::add_fresh_entity(
        cx.world,
        item::new_entity(item_id, uuid, stack, &spec, yaw),
    );
    let entity = cx.id;
    cx.world
        .context()
        .observe(|| Observed::ItemDroppedByEntity {
            entity,
            item_entity: id,
            item: observed,
        });
    Some(id)
}

/// `mobInteract`'s species part: nothing; the breeding core decides.
pub fn interact(_cx: &mut MobCtx<'_>, _player: i32, _hand: Hand) -> InteractionResult {
    InteractionResult::Pass
}

/// The mob's sound events: the sound variant's adult or baby set (`classic` or `picky`).
pub fn sounds(mob: &Mob, _type_id: i32) -> MobSoundSet {
    let picky = matches!(&mob.species, Species::Chicken(c) if c.sound_variant == "minecraft:picky");
    let names = if mob.is_baby() {
        [
            "minecraft:entity.baby_chicken.ambient",
            "minecraft:entity.baby_chicken.hurt",
            "minecraft:entity.baby_chicken.death",
            "minecraft:entity.baby_chicken.step",
        ]
    } else if picky {
        [
            "minecraft:entity.chicken_picky.ambient",
            "minecraft:entity.chicken_picky.hurt",
            "minecraft:entity.chicken_picky.death",
            // The built-in picky sound variant names the classic step in 26.3 and the picky
            // step in 26.4.
            if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
                "minecraft:entity.chicken_picky.step"
            } else {
                "minecraft:entity.chicken.step"
            },
        ]
    } else {
        [
            "minecraft:entity.chicken.ambient",
            "minecraft:entity.chicken.hurt",
            "minecraft:entity.chicken.death",
            "minecraft:entity.chicken.step",
        ]
    };
    MobSoundSet {
        ambient: sound_id(names[0]),
        hurt: sound_id(names[1]),
        death: sound_id(names[2]),
        step: sound_id(names[3]),
    }
}

/// `isFood`: `#minecraft:chicken_food`.
pub fn is_food(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:chicken_food")
}

/// `getBaseExperienceReward`: 10 for a jockey, else an animal's 1 to 3 (none for a chick).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

#[cfg(test)]
mod tests;
