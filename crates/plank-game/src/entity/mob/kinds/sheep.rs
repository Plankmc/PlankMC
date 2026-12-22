//! `minecraft:sheep` (M11b WPS): goals, grazing, shearing, the wool colour, dyeing and the
//! colour of bred lambs.
//!
//! **Goals** (insertion order): float 0, panic 1.25 (1), breed 1.0 (2), tempt 1.1 with
//! `#sheep_food` (3), follow parent 1.1 (4), eat block (5,
//! [`crate::entity::ai::goal::eat_block`]), water-avoiding stroll 1.0 (6), look at players
//! within 6 (7), random look around (8).
//!
//! **The colour at spawn** ([`random_color`], `finalizeSpawn` before the ageable part, from the
//! level random `L`): the biome's configuration (warm when the biome is in
//! `#spawns_warm_variant_farm_animals`, else cold when in `#spawns_cold_variant_farm_animals`,
//! else temperate) picks with `nextInt(100)` among four rare colours (5, 5, 5, 3) and the common
//! one (82: white, brown or black); the common one then draws `nextInt(500)`, pink on 499.
//!
//! **Eating** ([`ate`], after the eat block goal ate): Paper's `entity.sheep_regrow_wool` hook
//! (a cancel skips the rest), the wool grows back, and a lamb that can age up grows 60 seconds.
//!
//! **Shearing** ([`interact`]): shears on a sheep that is neither sheared nor a lamb roll the
//! drops (the `shearing/sheep` table: its colour's table rolls `uniform(1, 3)` wool from the
//! `minecraft:shearing/sheep` sequence), then Paper's `player.shear_entity` hook (a cancel
//! passes); then `entity.sheep.shear` (players' source, a `sound_entity` on the sheep), each
//! wool item dropped one block above the sheep (`spawnAtLocation` with the `entity.drop_item`
//! hook) and pushed by
//! `((a − b) × 0.1, c × 0.05, (d − e) × 0.1)` from `E`, and the wool sheared. The answer is a
//! server swing; the shears' durability is the caller's (`hurtAndBreak(1)`). Shears on a sheep
//! that is not ready consume the action without effect.
//!
//! **Dyeing** ([`dye`]): a dye of another colour on a live, unsheared sheep plays
//! `item.dye.use` at the sheep for everyone but the player, then asks Paper's
//! `entity.sheep_dye_wool` hook (a cancel passes; a change picks the colour), and the colour
//! changes. The answer is a client swing; the caller uses up one dye. In 26.3 the `DyeItem`
//! hook runs it after the mob's own interaction (the breeding core) passed; in 26.4 it is
//! `Sheep.mobInteract`'s branch before `super.mobInteract`, it reads `#sheep_wool_dyes`, and
//! it answers CONSUME for a sheep that already has the colour.
//!
//! **Lambs** ([`mixed_color`]): the colour the two parents' dyes craft into (a 2×1 crafting
//! grid), else either parent's by `L.nextBoolean()`.

use plank_items::components::scalar::DyeColor;
use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::{SheepData, Species};
use super::super::{Mob, MobCtx};
use super::cow::{hand_item, item_tagged, player_ref};
use crate::entity::EntityRef;
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, PanicGoal, TemptGoal};
use crate::entity::ai::goal::eat_block::EatBlockGoal;
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::entity::item::{self, DEFAULT_PICKUP_DELAY, SpawnSpec};
use crate::hooks::{
    Decision, EntityDropItem, ItemRef, Observed, ShearEntity, SheepDyeWool, SheepRegrowWool,
};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::util::uuid::insecure_uuid;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};

/// The random sequence of `shearing/sheep`.
pub const SHEARING_SEQUENCE: &str = "minecraft:shearing/sheep";

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(1, GoalKind::Panic(PanicGoal::new(1.25)));
    goals.add(2, GoalKind::Breed(BreedGoal::new(1.0)));
    goals.add(3, GoalKind::Tempt(TemptGoal::new(1.1, type_id, false)));
    goals.add(4, GoalKind::FollowParent(FollowParentGoal::new(1.1)));
    goals.add(5, GoalKind::EatBlock(EatBlockGoal::default()));
    goals.add(
        6,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    goals.add(
        7,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
}

/// `isFood`: `#minecraft:sheep_food`.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:sheep_food")
}

/// The mob's sound events.
pub fn sounds(_mob: &Mob, _type_id: i32) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id("minecraft:entity.sheep.ambient"),
        hurt: sound_id("minecraft:entity.sheep.hurt"),
        death: sound_id("minecraft:entity.sheep.death"),
        step: sound_id("minecraft:entity.sheep.step"),
    }
}

/// `getBaseExperienceReward`: an animal's 1 to 3 (none for a lamb).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// The sheep fields of the mob in `cx`.
fn sheep(cx: &MobCtx<'_>) -> Option<SheepData> {
    match &cx.mob().species {
        Species::Sheep(data) => Some(*data),
        _ => None,
    }
}

/// Changes the sheep fields of the mob in `cx` and writes the synched wool byte.
fn update(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut SheepData)) {
    let type_id = cx.type_id();
    let data = match &mut cx.mob_mut().species {
        Species::Sheep(data) => {
            f(data);
            *data
        }
        _ => return,
    };
    sync_wool(type_id, data, &mut cx.base_mut().data);
}

/// Writes the synched `DATA_WOOL_ID` byte of `sheep` into `data` (0, white and unsheared,
/// stays unset).
pub fn sync_wool(type_id: i32, sheep: SheepData, data: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_WOOL_ID") else {
        return;
    };
    match sheep.wool_byte() {
        0 => data.reset(slot),
        byte => data.set(slot, DataValue::Byte(byte)),
    }
}

/// `readyForShearing`: neither sheared nor a lamb.
pub fn ready_for_shearing(cx: &MobCtx<'_>) -> bool {
    sheep(cx).is_some_and(|sheep| !sheep.sheared) && !cx.mob().is_baby()
}

/// `mobInteract`'s species part: shearing (see the module documentation); `Pass` hands over to
/// the breeding core. In 26.4 the dye branch lives here too, before the breeding path.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:shears" {
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            return dye(cx, player, hand);
        }
        return InteractionResult::Pass;
    }
    if !ready_for_shearing(cx) {
        return InteractionResult::Consume;
    }
    let drops = shearing_drops(cx);
    let event = ShearEntity {
        player: player_ref(cx, player),
        entity: cx.id,
        item: ItemRef {
            item: "minecraft:shears",
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if hooks
        .ask(|hooks| hooks.shear_entity(scope, &event))
        .is_cancelled()
    {
        return InteractionResult::Pass;
    }
    // `level.playSound(null, this, ...)`: `sound_entity` bound to the sheep, heard by
    // everyone, a silent sheep too.
    if let Some(sound) = sound_id("minecraft:entity.sheep.shear") {
        let entity = cx.id;
        cx.world
            .context()
            .events
            .entities
            .push(EntityEvent::SoundEntity {
                sound,
                source: SoundSource::Players,
                entity,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
    spawn_shearing_drops(cx, drops);
    update(cx, |sheep| sheep.sheared = true);
    // `this.gameEvent(GameEvent.SHEAR, player)`.
    let position = cx.base().pos;
    cx.world.post_game_event(
        GameEvent::SHEAR,
        position,
        &GameEventContext::of(EntityRef::Player(player)),
    );
    InteractionResult::Success(SwingSource::Server)
}

/// `Shearable.shear(level, SoundSource.BLOCKS, tool)` for a dispenser (no player, no
/// `player.shear_entity` hook): the shear sound in the blocks category, the wool drops
/// with their jitter, the sheared flag. Whether the sheep was ready.
pub fn shear_for_dispenser(cx: &mut MobCtx<'_>) -> bool {
    if !ready_for_shearing(cx) {
        return false;
    }
    let drops = shearing_drops(cx);
    if let Some(sound) = sound_id("minecraft:entity.sheep.shear") {
        let entity = cx.id;
        cx.world
            .context()
            .events
            .entities
            .push(EntityEvent::SoundEntity {
                sound,
                source: SoundSource::Blocks,
                entity,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
    spawn_shearing_drops(cx, drops);
    update(cx, |sheep| sheep.sheared = true);
    true
}

/// The shearing drops of the sheep in `cx`, each spawned above it with the shear
/// callback's motion jitter (`Sheep.shear`'s drop consumer).
fn spawn_shearing_drops(cx: &mut MobCtx<'_>, drops: Vec<ItemStack>) {
    for stack in drops {
        let Some(spawned_id) = spawn_above(cx, stack) else {
            continue;
        };
        // Draw order matters per drop: a sideways pair, the rise, then sideways
        // again. A failed spawn draws none of these.
        let entity_random = cx.e();
        let sideways_x = (entity_random.next_float() - entity_random.next_float()) * 0.1;
        let upward_push = entity_random.next_float() * 0.05;
        let sideways_z = (entity_random.next_float() - entity_random.next_float()) * 0.1;
        if let Some(dropped) = cx.world.context().entities.get_mut(spawned_id) {
            let motion = dropped.base.motion;
            dropped.base.motion = Vec3::new(
                motion.x + f64::from(sideways_x),
                motion.y + f64::from(upward_push),
                motion.z + f64::from(sideways_z),
            );
        }
    }
}

/// The shearing drops of the sheep in `cx` (`generateDefaultDrops`): `uniform(1, 3)` single
/// wool items of its colour, the count drawn from the `minecraft:shearing/sheep` sequence.
pub fn shearing_drops(cx: &mut MobCtx<'_>) -> Vec<ItemStack> {
    let color = sheep(cx).map_or(0, |sheep| sheep.color);
    let count = cx
        .world
        .context()
        .loot_sequences
        .get(SHEARING_SEQUENCE)
        .next_int_bounded(3)
        + 1;
    let Some(wool) = ItemId::from_name(&format!("minecraft:{}_wool", color_name(color))) else {
        return Vec::new();
    };
    (0..count).map(|_| ItemStack::of(wool, 1)).collect()
}

/// `spawnAtLocation(stack, 1.0F)` with Paper's `entity.drop_item` hook: a new item entity one
/// block above the sheep (its id, then the UUID, yaw and default motion from `E`, the default
/// pickup delay); a cancel adds nothing. Its id once added.
fn spawn_above(cx: &mut MobCtx<'_>, stack: ItemStack) -> Option<i32> {
    spawn_with_offset(cx, stack, 1.0)
}

/// `spawnAtLocation(stack, offset)`: [`spawn_above`] with the vertical offset `dy` (CU: the
/// sulfur cube's item).
pub(super) fn spawn_with_offset(cx: &mut MobCtx<'_>, stack: ItemStack, dy: f64) -> Option<i32> {
    spawn_with_offset_vec(cx, stack, Vec3::new(0.0, dy, 0.0))
}

/// `spawnAtLocation(stack, offset)` with a full offset vector (the equipment-shearing drop
/// at the passenger-attachment average): the item entity's id, then the UUID, yaw and
/// default motion from `E`, the default pickup delay; a cancelled drop adds nothing.
pub(crate) fn spawn_with_offset_vec(
    cx: &mut MobCtx<'_>,
    stack: ItemStack,
    offset: Vec3,
) -> Option<i32> {
    if stack.is_empty() {
        return None;
    }
    let base = cx.base().pos;
    let pos = Vec3::new(base.x + offset.x, base.y + offset.y, base.z + offset.z);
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
    if hooks
        .ask(|hooks| hooks.entity_drop_item(scope, &event))
        .is_cancelled()
    {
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

/// `DyeItem.interactLivingEntity` on a sheep in 26.3, `Sheep.mobInteract`'s dye branch in
/// 26.4 (see the module documentation).
pub fn dye(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    let is_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    // 26.4 reads the item tag; 26.3 the `DyeItem` class, whose items are these same dyes.
    if is_26_4 && !item_tagged(item, "minecraft:sheep_wool_dyes") {
        return InteractionResult::Pass;
    }
    let Some(color) = dye_of(item) else {
        return InteractionResult::Pass;
    };
    let Some(current) = sheep(cx) else {
        return InteractionResult::Pass;
    };
    let alive = cx.entity().is_some_and(|e| e.base.is_alive()) && cx.mob().living.health > 0.0;
    if !alive || current.sheared {
        return InteractionResult::Pass;
    }
    if current.color == color {
        // The 26.4 branch answers CONSUME for a sheep that already has the colour; the
        // 26.3 item hook answers PASS.
        return if is_26_4 {
            InteractionResult::Consume
        } else {
            InteractionResult::Pass
        };
    }
    if let Some(sound) = sound_id("minecraft:item.dye.use") {
        let pos = cx.base().pos;
        cx.world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Players,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: Some(player),
        });
    }
    let event = SheepDyeWool {
        entity: cx.id,
        player: Some(player_ref(cx, player)),
        color,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let color = match hooks.ask(|hooks| hooks.sheep_dye_wool(scope, &event)) {
        Decision::Allow => color,
        Decision::Cancel => return InteractionResult::Pass,
        Decision::Modify(other) => other & 15,
    };
    update(cx, |sheep| sheep.color = color);
    InteractionResult::Success(SwingSource::Client)
}

/// `ate()` of a sheep: see the module documentation.
pub fn ate(cx: &mut MobCtx<'_>) {
    let regrow_event = SheepRegrowWool { entity: cx.id };
    let hook_port = cx.hooks();
    let world_scope = cx.world.context_ref().hook_scope();
    // The hook is asked before anything mutates; a cancel leaves the sheep as it was.
    match hook_port.ask(|port| port.sheep_regrow_wool(world_scope, &regrow_event)) {
        Decision::Cancel => return,
        Decision::Allow | Decision::Modify(()) => {}
    }
    cx.game_event(GameEvent::EAT);
    let sheep_type_id = cx.type_id();
    let regrown = if let Species::Sheep(record) = &mut cx.mob_mut().species {
        record.sheared = false;
        Some(*record)
    } else {
        None
    };
    if let Some(record) = regrown {
        sync_wool(sheep_type_id, record, &mut cx.base_mut().data);
    }
    if super::super::breeding::can_age_up(cx.mob()) {
        super::super::breeding::age_up(cx, 60, false);
    }
}

/// The dye id of `item`'s `dye` component (the 16 dyes), `None` for other items.
pub fn dye_of(item: ItemId) -> Option<u8> {
    let name = item
        .name()
        .strip_prefix("minecraft:")?
        .strip_suffix("_dye")?;
    DyeColor::ALL
        .iter()
        .position(|color| color.name() == name)
        .and_then(|id| u8::try_from(id).ok())
}

/// The name of dye id `color` (`white` for an unknown id).
pub fn color_name(color: u8) -> &'static str {
    DyeColor::from_index(usize::from(color)).map_or("white", DyeColor::name)
}

/// `SheepColorSpawnRules.getSheepColor`: see the module documentation. `warm` and `cold` are
/// the biome's tags.
pub fn random_color(warm: bool, cold: bool, l: &mut dyn RandomSource) -> u8 {
    // (rare colours with their weights, the common colour); dye ids.
    let (rare, common): ([(u8, i32); 4], u8) = if warm {
        ([(7, 5), (8, 5), (0, 5), (15, 3)], 12)
    } else if cold {
        ([(8, 5), (7, 5), (0, 5), (12, 3)], 15)
    } else {
        ([(15, 5), (7, 5), (8, 5), (12, 3)], 0)
    };
    let mut selection = l.next_int_bounded(100);
    for (color, weight) in rare {
        selection -= weight;
        if selection < 0 {
            return color;
        }
    }
    if l.next_int_bounded(500) < 499 {
        common
    } else {
        6
    }
}

/// `DyeColor.getMixedColor`: see the module documentation.
pub fn mixed_color(first: u8, second: u8, l: &mut crate::loot::random::LegacyRandom) -> u8 {
    if let Some(mixed) = crafted_mix(first, second) {
        return mixed;
    }
    // `nextBoolean`.
    if l.next(1) != 0 { first } else { second }
}

/// `findColorMixInRecipes`: the dye a 2×1 crafting grid of the two colours' dyes makes.
fn crafted_mix(first: u8, second: u8) -> Option<u8> {
    let dye = |color: u8| {
        ItemId::from_name(&format!("minecraft:{}_dye", color_name(color)))
            .map(|id| ItemStack::of(id, 1))
    };
    let grid = [dye(first)?, dye(second)?];
    let input = crate::recipe::input::CraftingInput::of_grid(2, 1, &grid);
    let manager = crate::recipe::manager();
    let recipe = manager.get(manager.find_crafting(&input, None)?)?;
    let result = crate::recipe::matching::assemble(recipe, &input);
    if result.is_empty() {
        return None;
    }
    result.get(plank_items::ComponentType::DYE)?;
    u8::try_from(crate::recipe::matching::dye_color(&result) as usize).ok()
}

#[cfg(test)]
mod tests;
