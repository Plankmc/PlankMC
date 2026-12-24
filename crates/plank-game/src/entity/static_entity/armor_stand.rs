//! Armor stands (v1.0): `ArmorStand`'s stored state and rules on a static record.
//!
//! The stand keeps its stored compound ([`StaticEntity::raw`]): `Small`, `ShowArms`,
//! `NoBasePlate`, `Marker`, `Invisible`, `DisabledSlots`, `Pose`, `Health` and the equipment
//! (`equipment`, or the older `HandItems`/`ArmorItems`, which the first change converts).
//!
//! * Dimensions ([`dimensions`], [`scaled_dimensions`]): 0.5 by 1.975, half of it when
//!   small, nothing for a marker, all times the `minecraft:scale` attribute.
//! * Interaction ([`interact`]): the slot a click falls on by its height on the stand, the
//!   slot an item wears in, the disabled-slot bits (taking at +8, putting at +16), arms needed
//!   for the hands, creative players copying an item onto an empty slot, and the swap with the
//!   hand. A marker or an item that names does not interact.
//! * Hurt ([`hurt`]): vanilla's `hurtServer`: damage that always kills, explosions, fire and
//!   lava, and the player's hits (the first wobbles, a second within five ticks breaks it,
//!   creative players break it at once); a broken stand drops itself (a player's hit) and its
//!   equipment, plays its break sound and sends block particles.
//! * Tick ([`tick`]): a stand with physics (not a marker, with gravity) falls and is moved by
//!   its block's friction; a burning one takes fire damage; block contact effects apply.

use plank_items::ItemStack;
use plank_items::components::ComponentType;
use plank_items::components::ComponentValue;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::{
    EQUIPMENT, StaticEntity, StaticKind, is_creative_player, item_named_like, play_sound,
    post_event,
};
use crate::entity::events::EntityEvent;
use crate::entity::item;
use crate::entity::physics::movement::{self, MoverType};
use crate::entity::physics::support;
use crate::entity::vehicle::record::{MinecartKind, VehicleKind};
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::events::{Particle, SoundSource, WorldEvent};
use crate::world::game_event::GameEvent;

#[cfg(test)]
mod tests;

/// `ArmorStand.WOBBLE_TIME`: a second hit within this many ticks of the first breaks it.
pub const WOBBLE_TIME: i64 = 5;
/// The entity event of the hit wobble (`broadcastEntityEvent(stand, 32)`).
pub const HIT_EVENT: i8 = 32;
/// `DISABLE_TAKING_OFFSET`.
const DISABLE_TAKING: i32 = 8;
/// `DISABLE_PUTTING_OFFSET`.
const DISABLE_PUTTING: i32 = 16;
/// The stand's gravity (`minecraft:gravity` of a living entity).
const GRAVITY: f64 = 0.08;
/// The stand's vertical drag.
const AIR_DRAG: f64 = 0.98_f32 as f64;
/// `LivingEntity.aiStep`'s threshold below which a motion component is zeroed.
const NEGLIGIBLE_MOTION: f64 = 0.003;

/// Whether `entity` is an armor stand record.
pub fn is_armor_stand(entity: &Entity) -> bool {
    matches!(&entity.kind, EntityKind::Static(stored) if stored.kind() == Some(StaticKind::ArmorStand))
}

/// Whether the stored stand is `Small`.
pub fn is_small(raw: &Compound) -> bool {
    raw.boolean("Small").unwrap_or(false)
}

/// Whether the stored stand is a `Marker`.
pub fn is_marker(raw: &Compound) -> bool {
    raw.boolean("Marker").unwrap_or(false)
}

/// The stand's own value of `attribute` (a resistance: its saved attributes and equipment),
/// 0 for an entity that is no stand. A stand is a living entity.
pub fn resistance(entity: &Entity, attribute: &str) -> f64 {
    match &entity.kind {
        EntityKind::Static(stored) if stored.kind() == Some(StaticKind::ArmorStand) => stored
            .attributes(entity.base.type_id)
            .map_or(0.0, |attributes| attributes.value(attribute)),
        _ => 0.0,
    }
}

/// Whether the stored stand has arms.
pub fn shows_arms(raw: &Compound) -> bool {
    raw.boolean("ShowArms").unwrap_or(false)
}

/// The stored `DisabledSlots` bits.
fn disabled_bits(raw: &Compound) -> i32 {
    raw.int("DisabledSlots").unwrap_or(0)
}

/// The box size of the stand `raw` of type `type_id` (`getDefaultDimensions`): nothing for a
/// marker, half of the type's size when small.
pub fn dimensions(type_id: i32, raw: &Compound) -> (f32, f32) {
    if is_marker(raw) {
        return (0.0, 0.0);
    }
    let (width, height) =
        crate::entity::types::info(type_id).map_or((0.5, 1.975), |i| (i.width, i.height));
    if is_small(raw) {
        (width * 0.5, height * 0.5)
    } else {
        (width, height)
    }
}

/// `LivingEntity.getScale` of the stored stand: its `minecraft:scale` attribute (the
/// definition clamps it to 0.0625..=16), 1 when its type has no attribute supplier.
pub fn get_scale(stored: &StaticEntity, type_id: i32) -> f32 {
    stored.attributes(type_id).map_or(1.0, |map| {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla narrows the attribute value to a float"
        )]
        let scale = map.value(crate::attribute::definitions::names::SCALE) as f32;
        scale
    })
}

/// `ArmorStand`'s eye height (`getDimensions(pose).eyeHeight`): a marker's fixed
/// dimensions have no eye height and ignore the scale; a small stand's
/// `BABY_DIMENSIONS` eye (0.9875) and the type's (1.7775) scale with the
/// `minecraft:scale` attribute.
pub fn eye_height(stored: &StaticEntity, type_id: i32) -> f32 {
    if is_marker(&stored.raw) {
        return 0.0;
    }
    let scale = get_scale(stored, type_id);
    if is_small(&stored.raw) {
        return 0.9875 * scale;
    }
    crate::entity::types::info(type_id).map_or(1.7775, |info| info.eye_height) * scale
}

/// `LivingEntity.getDimensions`: the default box ([`dimensions`]) scaled by
/// [`get_scale`].
pub fn scaled_dimensions(type_id: i32, stored: &StaticEntity) -> (f32, f32) {
    let (width, height) = dimensions(type_id, &stored.raw);
    let scale = get_scale(stored, type_id);
    (width * scale, height * scale)
}

/// Sets the box of a stand record after it was decoded or its flags changed
/// (`refreshDimensions`).
pub fn apply_dimensions(base: &mut crate::entity::EntityBase, stored: &StaticEntity) {
    if stored.kind() == Some(StaticKind::ArmorStand) {
        let (width, height) = scaled_dimensions(base.type_id, stored);
        base.width = width;
        base.height = height;
    }
}

/// [`apply_dimensions`] on the stored stand `id`, with its index entry updated.
pub fn refresh_dimensions_world(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Static(stored) = &entity.kind else {
        return;
    };
    if stored.kind() != Some(StaticKind::ArmorStand) {
        return;
    }
    let (width, height) = scaled_dimensions(entity.base.type_id, stored);
    entity.base.width = width;
    entity.base.height = height;
    world.context().entities.moved(id);
}

/// Whether the stand has physics (`hasPhysics`): not a marker, with gravity.
pub(crate) fn has_physics(entity: &Entity, raw: &Compound) -> bool {
    !is_marker(raw) && !entity.base.no_gravity
}

/// `isDisabled(slot)`: its bit is set, or a hand slot of a stand without arms.
fn is_disabled(raw: &Compound, slot: EquipmentSlot) -> bool {
    disabled_bits(raw) & (1 << slot.id()) != 0
        || (matches!(slot, EquipmentSlot::Mainhand | EquipmentSlot::Offhand) && !shows_arms(raw))
}

/// `canUseSlot`: neither the body nor the saddle slot, nor a disabled one.
pub fn can_use_slot(raw: &Compound, slot: EquipmentSlot) -> bool {
    !matches!(slot, EquipmentSlot::Body | EquipmentSlot::Saddle) && !is_disabled(raw, slot)
}

/// `getEquipmentSlotForItem`: the slot the item's `equippable` names when the stand can use it,
/// else the main hand.
pub fn slot_for_item(raw: &Compound, stack: &ItemStack) -> EquipmentSlot {
    match crate::menu::slot::equippable(stack) {
        Some(equippable) if can_use_slot(raw, equippable.slot) => equippable.slot,
        _ => EquipmentSlot::Mainhand,
    }
}

/// The stack in `slot` of the stand (empty when none).
pub fn item_in(stored: &StaticEntity, slot: EquipmentSlot) -> ItemStack {
    stored
        .equipment()
        .into_iter()
        .find(|(s, _)| *s == slot)
        .map_or_else(ItemStack::default, |(_, stack)| stack)
}

/// Writes `stack` into `slot` of the stand (`equipment.set`): the modern `equipment` compound
/// holds the non-empty slots in slot order and replaces the older lists.
pub fn set_item_in(stored: &mut StaticEntity, slot: EquipmentSlot, stack: &ItemStack) {
    let mut all = stored.equipment();
    all.retain(|(s, _)| *s != slot);
    if !stack.is_empty() {
        all.push((slot, stack.clone()));
    }
    let mut equipment = Compound::new();
    for (candidate, key) in EQUIPMENT {
        if let Some((_, held)) = all.iter().find(|(s, _)| *s == candidate)
            && let Ok(tag) = held.to_nbt()
        {
            equipment.insert(key, tag);
        }
    }
    stored.raw.remove("HandItems");
    stored.raw.remove("ArmorItems");
    if equipment.is_empty() {
        stored.raw.remove("equipment");
    } else {
        stored.raw.insert("equipment", equipment);
    }
}

/// `getClickedSlot`: the slot a click `location` (relative to the stand) falls on, by its
/// height in units of the stand's scale.
fn clicked_slot(stored: &StaticEntity, location: Vec3) -> EquipmentSlot {
    let small = is_small(&stored.raw);
    let has = |slot| !item_in(stored, slot).is_empty();
    let scale = if small { 0.5 } else { 1.0 };
    let y = location.y / scale;
    let feet_top = 0.1 + if small { 0.8 } else { 0.45 };
    let chest_bottom = 0.9 + if small { 0.3 } else { 0.0 };
    let chest_top = 0.9 + if small { 1.0 } else { 0.7 };
    let legs_top = 0.4 + if small { 1.0 } else { 0.8 };
    if (0.1..feet_top).contains(&y) && has(EquipmentSlot::Feet) {
        EquipmentSlot::Feet
    } else if (chest_bottom..chest_top).contains(&y) && has(EquipmentSlot::Chest) {
        EquipmentSlot::Chest
    } else if (0.4..legs_top).contains(&y) && has(EquipmentSlot::Legs) {
        EquipmentSlot::Legs
    } else if y >= 1.6 && has(EquipmentSlot::Head) {
        EquipmentSlot::Head
    } else if !has(EquipmentSlot::Mainhand) && has(EquipmentSlot::Offhand) {
        EquipmentSlot::Offhand
    } else {
        EquipmentSlot::Mainhand
    }
}

/// What a player's use of a stand did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandUse {
    /// Nothing (a marker, or no swap was possible): the interaction passes.
    Pass,
    /// Refused (a disabled slot, a hand without arms).
    Fail,
    /// An item moved.
    Success,
}

/// The outcome of [`interact`].
#[derive(Debug, Clone, PartialEq)]
pub struct StandInteraction {
    /// The result.
    pub result: StandUse,
    /// What the interacting hand holds afterwards, when it changed.
    pub hand: Option<ItemStack>,
    /// The slots whose item changed, in the order they were set.
    pub changed: Vec<EquipmentSlot>,
}

impl StandInteraction {
    const fn plain(result: StandUse) -> Self {
        Self {
            result,
            hand: None,
            changed: Vec::new(),
        }
    }
}

/// `ArmorStand.interact` for a player in survival or creative (`creative` is
/// `hasInfiniteMaterials`) holding `held`, clicking at `location` relative to the stand: see
/// the module documentation. `names` is whether the held item is a name tag, which the stand
/// leaves to the item.
pub fn interact(
    world: &mut dyn BlockWorld,
    id: i32,
    creative: bool,
    names: bool,
    held: &ItemStack,
    location: Vec3,
) -> StandInteraction {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return StandInteraction::plain(StandUse::Pass);
    };
    let EntityKind::Static(stored) = &entity.kind else {
        return StandInteraction::plain(StandUse::Pass);
    };
    if stored.kind() != Some(StaticKind::ArmorStand) || is_marker(&stored.raw) || names {
        return StandInteraction::plain(StandUse::Pass);
    }
    let raw = &stored.raw;
    let for_item = slot_for_item(raw, held);
    let mut slot = for_item;
    if held.is_empty() {
        let clicked = clicked_slot(stored, location);
        slot = if is_disabled(raw, clicked) {
            for_item
        } else {
            clicked
        };
        if item_in(stored, slot).is_empty() {
            return StandInteraction::plain(StandUse::Pass);
        }
    } else {
        if is_disabled(raw, for_item) {
            return StandInteraction::plain(StandUse::Fail);
        }
        if matches!(for_item, EquipmentSlot::Mainhand | EquipmentSlot::Offhand) && !shows_arms(raw)
        {
            return StandInteraction::plain(StandUse::Fail);
        }
    }
    let current = item_in(stored, slot);
    let bits = disabled_bits(raw);
    let taking_blocked = !current.is_empty() && bits & (1 << (slot.id() + DISABLE_TAKING)) != 0;
    let putting_blocked = current.is_empty() && bits & (1 << (slot.id() + DISABLE_PUTTING)) != 0;
    if taking_blocked || putting_blocked {
        return StandInteraction::plain(StandUse::Pass);
    }
    // `swapItem`.
    let (placed, hand) = if creative && current.is_empty() && !held.is_empty() {
        (held.copy_with_count(1), held.clone())
    } else if held.is_empty() || held.count() <= 1 {
        (held.clone(), current.clone())
    } else if !current.is_empty() {
        return StandInteraction::plain(StandUse::Pass);
    } else {
        let mut rest = held.clone();
        let one = rest.split(1);
        (one, rest)
    };
    set_slot(world, id, slot, &current, &placed);
    StandInteraction {
        result: StandUse::Success,
        hand: Some(hand),
        changed: vec![slot],
    }
}

/// `setItemSlot(slot, stack)`: the slot changes, then `onEquipItem` plays the equip sound
/// (unless the stand is silent or the slot's item is not worn there) and tells the game
/// something was (un)equipped.
pub fn set_slot(
    world: &mut dyn BlockWorld,
    id: i32,
    slot: EquipmentSlot,
    old: &ItemStack,
    stack: &ItemStack,
) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let (pos, silent) = (entity.base.pos, entity.base.silent);
    if let EntityKind::Static(stored) = &mut entity.kind {
        set_item_in(stored, slot, stack);
    }
    if old.is_same_item_same_components(stack) {
        return;
    }
    let equippable = crate::menu::slot::equippable(stack).filter(|e| e.slot == slot);
    if !silent
        && let Some(equippable) = equippable
        && let Some(holder) = equippable.equip_sound.as_ref()
    {
        let _seed = world.context().entity_random.next_long();
        if let Some(sound) = equip_sound_id(holder) {
            world.context().events.entities.push(EntityEvent::Sound {
                sound,
                source: SoundSource::Neutral,
                pos,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
        }
    }
    let event = if crate::menu::slot::equippable(stack).is_some() {
        GameEvent::EQUIP
    } else {
        GameEvent::UNEQUIP
    };
    post_event(world, event, pos, Some(EntityRef::Stored(id)));
}

/// The `minecraft:sound_event` id of an equippable's sound holder.
fn equip_sound_id(holder: &plank_items::components::records::SoundHolder) -> Option<u32> {
    match holder {
        plank_items::registry::Holder::Reference(sound) => Some(sound.id()),
        plank_items::registry::Holder::Direct(direct) => {
            crate::interaction::consume::named_sound(&direct.sound_id.to_string())
        }
    }
}

/// The stand's health (`Health`, the maximum of 20 when missing).
fn health(raw: &Compound) -> f32 {
    raw.float("Health").unwrap_or(20.0)
}

/// `Entity.kill` of a stand: removed, and the game told it died.
fn kill(world: &mut dyn BlockWorld, id: i32, by: Option<EntityRef>) {
    super::kill_entity(world, id, by);
}

/// `playBrokenSound`.
fn play_broken_sound(world: &mut dyn BlockWorld, pos: Vec3) {
    play_sound(
        world,
        pos,
        "minecraft:entity.armor_stand.break",
        SoundSource::Neutral,
        1.0,
        1.0,
    );
}

/// `showBreakingParticles`: ten oak plank block particles around the stand.
fn show_breaking_particles(world: &mut dyn BlockWorld, snapshot: &Entity) {
    let Some(state) = plank_data::blocks::default_state("minecraft:oak_planks") else {
        return;
    };
    let base = &snapshot.base;
    let y = f64::from(snapshot.base.height).mul_add(0.666_666_666_666_666_6, base.pos.y);
    world.context().events.push(WorldEvent::Particles {
        particle: Particle::Block(state),
        override_limiter: false,
        always_show: false,
        pos: [base.pos.x, y, base.pos.z],
        dist: [base.width / 4.0, base.height / 4.0, base.width / 4.0],
        max_speed: [0.05; 3],
        count: 10,
    });
}

/// `Block.popResource(level, pos, stack)`: an item at a random point of the block, when the
/// `block_drops` rule is on.
fn pop_resource(world: &mut dyn BlockWorld, pos: BlockPos, stack: ItemStack) {
    if stack.is_empty() || !world.context_ref().rules.block_drops {
        return;
    }
    let spec = item::pop_resource(pos, &mut world.context().random);
    item::spawn(world, stack, &spec);
}

/// `brokenByAnything`: the break sound, then every equipment slot's item popped one block above
/// the stand's block (an item with `prevent_equipment_drop` vanishes).
fn broken_by_anything(world: &mut dyn BlockWorld, snapshot: &Entity) {
    let EntityKind::Static(stored) = &snapshot.kind else {
        return;
    };
    play_broken_sound(world, snapshot.base.pos);
    let above = snapshot.base.block_pos();
    let above = BlockPos::new(above.x, above.y + 1, above.z);
    for (_, stack) in stored.equipment() {
        if !crate::enchant::prevents_equipment_drop(&stack) {
            pop_resource(world, above, stack);
        }
    }
}

/// `brokenByPlayer`: the stand's item (named like it), then [`broken_by_anything`].
fn broken_by_player(world: &mut dyn BlockWorld, snapshot: &Entity) {
    let EntityKind::Static(stored) = &snapshot.kind else {
        return;
    };
    if let Some(item) = item_named_like("minecraft:armor_stand", &stored.raw) {
        pop_resource(world, snapshot.base.block_pos(), item);
    }
    broken_by_anything(world, snapshot);
}

/// `causeDamage`: the stand loses `damage` health and breaks when it falls to half a heart.
fn cause_damage(world: &mut dyn BlockWorld, id: i32, source: &DamageSource, damage: f32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Static(stored) = &entity.kind else {
        return;
    };
    let left = health(&stored.raw) - damage;
    let pos = entity.base.pos;
    if left <= 0.5 {
        let snapshot = entity.clone();
        broken_by_anything(world, &snapshot);
        kill(world, id, source.causing);
    } else {
        if let Some(entity) = world.context().entities.get_mut(id)
            && let EntityKind::Static(stored) = &mut entity.kind
        {
            stored.raw.insert("Health", left);
        }
        post_event(world, GameEvent::ENTITY_DAMAGE, pos, source.causing);
    }
}

/// `ArmorStand.hurtServer` of the stand `id`: whether the hit counted (vanilla answers `true`
/// only for a player's break or wobble).
#[allow(
    clippy::too_many_lines,
    reason = "vanilla's hurtServer, branch by branch"
)]
pub fn hurt(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Static(stored) = &entity.kind else {
        return false;
    };
    if stored.kind() != Some(StaticKind::ArmorStand) || !entity.base.is_alive() {
        return false;
    }
    // Snapshot the facts the branches read, ending the store borrow before recording.
    let snapshot = entity.clone();
    let base_invulnerable = entity.base.invulnerable;
    let on_fire = entity.base.remaining_fire_ticks > 0;
    let current_health = health(&stored.raw);
    let invisible = stored.is_invisible();
    let marker = is_marker(&stored.raw);
    // `LivingEntity.lastDamageSource` (Paper's 26.3 backport and 26.4): kept for the
    // shrieker's attacker resolution.
    super::hanging::record_last_damage(world, id, source);
    let by_mob = matches!(
        source.causing,
        Some(EntityRef::Stored(other))
            if matches!(
                world.context_ref().entities.get(other).map(|e| &e.kind),
                Some(EntityKind::Mob(_))
            )
    );
    if !world.context_ref().rules.mob_griefing && by_mob {
        return false;
    }
    if source.is_tagged("minecraft:bypasses_invulnerability") {
        kill(world, id, source.causing);
        return false;
    }
    let creative = is_creative_player(world.as_dyn(), source.causing);
    let invulnerable = base_invulnerable && !creative;
    if invulnerable || invisible || marker {
        return false;
    }
    if source.is_tagged("minecraft:is_explosion") {
        broken_by_anything(world, &snapshot);
        kill(world, id, source.causing);
        return false;
    }
    if source.is_tagged("minecraft:ignites_armor_stands") {
        if on_fire {
            cause_damage(world, id, source, 0.15);
        } else {
            ignite(world, id, 100);
        }
        return false;
    }
    if source.is_tagged("minecraft:burns_armor_stands") && current_health > 0.5 {
        cause_damage(world, id, source, 4.0);
        return false;
    }
    let can_break = source.is_tagged("minecraft:can_break_armor_stand");
    let always_kills = source.is_tagged("minecraft:always_kills_armor_stands");
    if !can_break && !always_kills {
        return false;
    }
    if let Some(EntityRef::Player(player)) = source.causing
        && let Some(facts) = super::player_facts(world.as_dyn(), player)
        && !crate::interaction::rules::may_build(facts.game_mode)
    {
        return false;
    }
    if creative {
        play_broken_sound(world, snapshot.base.pos);
        show_breaking_particles(world, &snapshot);
        kill(world, id, source.causing);
        return true;
    }
    let time = world.game_time();
    if time - snapshot.base.last_hit > WOBBLE_TIME && !always_kills {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::EntityEvent {
                id,
                event: HIT_EVENT,
            });
        post_event(
            world,
            GameEvent::ENTITY_DAMAGE,
            snapshot.base.pos,
            source.causing,
        );
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.last_hit = time;
        }
    } else {
        broken_by_player(world, &snapshot);
        show_breaking_particles(world, &snapshot);
        kill(world, id, source.causing);
    }
    true
}

/// `igniteForTicks`: the stand burns for `ticks` ticks (the stored `Fire`).
fn ignite(world: &mut dyn BlockWorld, id: i32, ticks: i32) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.remaining_fire_ticks = entity.base.remaining_fire_ticks.max(ticks);
        let fire = entity.base.remaining_fire_ticks;
        if let EntityKind::Static(stored) = &mut entity.kind {
            #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) cast")]
            stored.raw.insert("Fire", Tag::Short(fire as i16));
        }
    }
}

/// The eyes at `eyes` are under water, not in a bubble column.
fn submerged(world: &mut dyn BlockWorld, eyes: Vec3) -> bool {
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
    let block = BlockPos::new(
        eyes.x.floor() as i32,
        eyes.y.floor() as i32,
        eyes.z.floor() as i32,
    );
    crate::entity::physics::fluid::eyes_in_water_at(world.as_dyn(), eyes)
        && crate::blocks::families::state::name(world.state(block)) != "minecraft:bubble_column"
}

/// The tick of a stand: burning, block contact and, with physics, falling.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if !matches!(entity.kind, EntityKind::Static(_)) || !entity.base.is_alive() {
        return;
    }
    if entity.base.vehicle.is_some() {
        let pos = entity.base.pos;
        let eyes = Vec3::new(
            pos.x,
            pos.y + f64::from(crate::entity::mob::eye_height_of(entity)),
            pos.z,
        );
        if submerged(world, eyes) {
            crate::entity::mount::dismount_submerged(world, id);
        }
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Static(stored) = &entity.kind else {
        return;
    };
    if !has_physics(entity, &stored.raw) {
        return;
    }
    // `Entity.baseTick`: a burning stand takes one fire damage a second.
    if entity.base.remaining_fire_ticks > 0 {
        let burning = entity.base.remaining_fire_ticks;
        if burning % 20 == 0 {
            hurt(world, id, &DamageSource::of("minecraft:on_fire"));
        }
        let Some(entity) = world.context().entities.get_mut(id) else {
            return;
        };
        entity.base.remaining_fire_ticks = burning - 1;
        if let EntityKind::Static(stored) = &mut entity.kind {
            #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) cast")]
            stored.raw.insert("Fire", Tag::Short((burning - 1) as i16));
        }
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    // `aiStep`: negligible motion is zero.
    for axis in [
        &mut entity.base.motion.x,
        &mut entity.base.motion.y,
        &mut entity.base.motion.z,
    ] {
        if axis.abs() < NEGLIGIBLE_MOTION {
            *axis = 0.0;
        }
    }
    let (before, was_on_ground, motion) =
        (entity.base.pos, entity.base.on_ground, entity.base.motion);
    // `travelInAir`: the friction of the block under a stand that is on the ground before it
    // moves; gravity and drag on Y.
    let supported = entity.base.physics.support.block;
    let friction = if was_on_ground {
        let below = support::on_pos(world.as_dyn(), before, supported, support::BELOW_OFFSET);
        support::friction(world.state(below)) * 0.91
    } else {
        0.91
    };
    movement::move_entity(world, id, MoverType::SelfMove, motion);
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let m = entity.base.motion;
    entity.base.motion = Vec3::new(
        m.x * f64::from(friction),
        (m.y - GRAVITY) * AIR_DRAG,
        m.z * f64::from(friction),
    );
    let (pos, on_ground) = (entity.base.pos, entity.base.on_ground);
    if pos != before || on_ground != was_on_ground {
        let base = entity.base.clone();
        if let EntityKind::Static(stored) = &mut entity.kind {
            stored.write_base(&base, None);
        }
    }
    push_minecarts(world, id);
}

/// How close, squared, a stand's position must be to a cart's for the stand to push it.
const PUSH_DISTANCE_SQUARED: f64 = 0.2;

/// `ArmorStand.pushEntities`: at the end of its tick a stand shoves the rideable minecarts it
/// stands in, and is shoved back.
fn push_minecarts(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let (area, pos) = (entity.base.bounding_box(), entity.base.pos);
    let mut carts = Vec::new();
    world.context_ref().entities.query_each(&area, |_, other| {
        let Some(other) = other else {
            return;
        };
        let rideable = matches!(&other.kind, EntityKind::Vehicle(vehicle)
            if matches!(vehicle.kind, VehicleKind::Minecart(MinecartKind::Rideable)));
        let at = other.base.pos;
        let (dx, dy, dz) = (at.x - pos.x, at.y - pos.y, at.z - pos.z);
        if rideable && dx * dx + dy * dy + dz * dz <= PUSH_DISTANCE_SQUARED {
            carts.push(other.id());
        }
    });
    for cart in carts {
        crate::entity::vehicle::minecart::pushed_by_mob(world, cart, id);
    }
}

/// The raw compound of a new stand at `pos` facing `yaw`.
pub fn new_raw(pos: Vec3, yaw: f32, custom_name: Option<Tag>) -> Compound {
    let mut raw = Compound::new()
        .with("id", "minecraft:armor_stand")
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(pos.x),
                Tag::Double(pos.y),
                Tag::Double(pos.z),
            ]),
        )
        .with(
            "Motion",
            Tag::List(vec![Tag::Double(0.0), Tag::Double(0.0), Tag::Double(0.0)]),
        )
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(yaw), Tag::Float(0.0)]),
        )
        .with("Air", Tag::Short(300))
        .with("OnGround", false)
        .with("Health", 20.0_f32)
        .with("Invisible", false)
        .with("Small", false)
        .with("ShowArms", false)
        .with("DisabledSlots", 0_i32)
        .with("NoBasePlate", false)
        .with("Pose", Compound::new())
        // A stand made by the item has its movement speed set and sent with its first update.
        .with(
            "attributes",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("id", "minecraft:movement_speed")
                    .with("base", 0.7_f64),
            )]),
        );
    if let Some(name) = custom_name {
        raw.insert("CustomName", name);
    }
    raw
}

/// The `custom_name` of an item as a stored text, for an entity made from it.
pub fn custom_name_of(stack: &ItemStack) -> Option<Tag> {
    match stack.get(ComponentType::CUSTOM_NAME)? {
        value @ ComponentValue::Text(_) => value
            .encode(ComponentType::CUSTOM_NAME, &plank_items::ops::NbtOps)
            .ok(),
        _ => None,
    }
}

/// `ArmorStand` dispenser behaviour: a stand spawns at the block `front` of a dispenser
/// facing a horizontal direction `yaw_direction` (a 3D direction value), at the block's bottom
/// centre, facing the way the dispenser does (no obstruction check, no snapping).
pub fn dispense_stand(
    world: &mut dyn BlockWorld,
    front: BlockPos,
    yaw_direction: i32,
    stack: &ItemStack,
) -> bool {
    let pos = Vec3::new(
        f64::from(front.x) + 0.5,
        f64::from(front.y),
        f64::from(front.z) + 0.5,
    );
    // `snapTo` draws the random yaw the dispenser's own then replaces.
    let _ = world.context().entity_random.next_float();
    #[allow(clippy::cast_precision_loss, reason = "0 to 270")]
    let yaw = if super::hanging::is_horizontal(yaw_direction) {
        super::hanging::data_2d(yaw_direction) as f32 * 90.0
    } else {
        270.0
    };
    super::place::spawn(world, super::place::stand_raw(pos, yaw, stack)).is_some()
}

/// `canEquipWithDispenser` for one stand of entity type `type_id`: the slot of `stack` (a
/// dispensable `equippable` the stand's type may wear) when the stand can use it and it is
/// empty. The caller checks the stand is alive.
pub fn can_equip_with_dispenser(
    stored: &StaticEntity,
    type_id: i32,
    stack: &ItemStack,
) -> Option<EquipmentSlot> {
    if stored.kind() != Some(StaticKind::ArmorStand) {
        return None;
    }
    let equippable = crate::menu::slot::equippable(stack)?;
    if !equippable.dispensable {
        return None;
    }
    let slot = equippable.slot;
    if !can_use_slot(&stored.raw, slot) || !item_in(stored, slot).is_empty() {
        return None;
    }
    if equippable
        .allowed_entities
        .as_ref()
        .is_some_and(|set| !crate::menu::slot::can_be_equipped_by(set, type_id))
    {
        return None;
    }
    Some(slot)
}

/// `EquipmentDispenseItemBehavior.dispenseEquipment` on a stand: one of `stack` goes into
/// `slot` of the stand `id`.
pub fn dispenser_equip(
    world: &mut dyn BlockWorld,
    id: i32,
    slot: EquipmentSlot,
    stack: &mut ItemStack,
) {
    let equip = stack.split(1);
    set_slot(world, id, slot, &ItemStack::default(), &equip);
}
