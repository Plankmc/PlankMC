//! Location-based enchantment effects (M10 design D34): `location_changed` with
//! `replace_disk` (Frost Walker's frosted ice) and attribute location effects (Soul Speed
//! with its boot damage), and the per-tick `tick` effects.
//!
//! `runLocationChangedEffects` keeps, per entity and slot, which location effects are active
//! (`activeLocationDependentEnchantments`): an effect becomes active when its requirements
//! start to hold (an `attribute` effect then adds its transient modifier), stays active while
//! they hold (entity effects such as `replace_disk` and `change_item_damage` run on every
//! change), and is deactivated when they stop holding or the item leaves the slot (the modifier
//! is removed). [`LocationEffectState`] is that memory; [`run_location_changed`],
//! [`stop_location_based_effects`] and [`run_tick_effects`] are the stateful entry points and
//! return what the caller applies ([`EnchantOutcome`]); blocks are placed directly.
//!
//! [`location_changed`] and [`tick_effects`] (the W0 signatures) build the entity's facts from
//! the world, run with a throwaway state and apply only the world side (blocks, sounds,
//! particles): the living tick should call the stateful forms with the entity's own state.

use plank_data::shapes::Aabb;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::condition::{EffectContext, EntityFacts, PlayerFactsPart, block_containing};
use super::effects::{
    BlockTest, EntityEffect, LocationEffect, ReplaceBlock, ReplaceDisk, SetBlockProperties,
    fluid_properties_match,
};
use super::equipment_enchantments;
use super::value::{EffectRandom, SourceRandom, float_to_int};
use crate::attribute::AttributeModifier;
use crate::entity::EntityRef;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The active location effects of one entity (`activeLocationDependentEnchantments`): per
/// slot and enchantment, the indexes of its active `location_changed` entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocationEffectState {
    active: Vec<(EquipmentSlot, u32, Vec<usize>)>,
}

impl LocationEffectState {
    /// Whether no effect is active.
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    fn take(&mut self, slot: EquipmentSlot, enchantment: u32) -> Vec<usize> {
        match self
            .active
            .iter()
            .position(|(s, e, _)| *s == slot && *e == enchantment)
        {
            Some(index) => self.active.remove(index).2,
            None => Vec::new(),
        }
    }

    fn put(&mut self, slot: EquipmentSlot, enchantment: u32, set: Vec<usize>) {
        if !set.is_empty() {
            self.active.push((slot, enchantment, set));
        }
    }
}

/// What a location or tick effect asks the caller to do.
#[derive(Debug, Clone, PartialEq)]
pub enum EnchantOutcome {
    /// `addTransientAttributeModifiers`: add `modifier` to `attribute`.
    AddModifier {
        /// The `minecraft:attribute` key.
        attribute: String,
        /// The modifier (`<id>/<slot>`).
        modifier: AttributeModifier,
    },
    /// `removeAttributeModifiers`: remove the modifier with this id from `attribute`.
    RemoveModifier {
        /// The `minecraft:attribute` key.
        attribute: String,
        /// The modifier (`<id>/<slot>`).
        modifier: AttributeModifier,
    },
    /// `ignite`: set the entity on fire for `seconds`.
    Ignite {
        /// Seconds.
        seconds: f32,
    },
    /// `damage_entity`: hurt the entity (the source's entity is the item's owner, itself).
    Damage {
        /// The `minecraft:damage_type` key.
        kind: String,
        /// The amount.
        amount: f32,
    },
    /// `change_item_damage`: the item in `slot` takes `amount` (`hurtAndBreak`).
    ItemDamage {
        /// The slot.
        slot: EquipmentSlot,
        /// The damage.
        amount: i32,
    },
    /// `apply_mob_effect`: the entity gains the mob effect `effect`
    /// (`minecraft:mob_effect` registry id) for `duration` ticks at `amplifier`.
    MobEffect {
        /// The `minecraft:mob_effect` registry id.
        effect: u32,
        /// Ticks.
        duration: i32,
        /// Amplifier.
        amplifier: i32,
    },
    /// `spawn_particles`: one particle burst of `particle` at `pos` with the velocity
    /// components as the packet's distances, `speed` on every axis and count 0 (the
    /// wrappers push it as a [`WorldEvent::Particles`]).
    Particles {
        /// The particle and its options.
        particle: crate::world::events::Particle,
        /// Position.
        pos: [f64; 3],
        /// The velocity on each axis.
        velocity: [f32; 3],
        /// The speed (the same on every axis).
        speed: f32,
    },
    /// `play_sound` at the entity (the wrappers push it as a [`WorldEvent::Sound`]).
    Sound {
        /// The `minecraft:sound_event` key.
        sound: String,
        /// Where.
        pos: Vec3,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
    },
}

/// `EnchantmentHelper.runLocationChangedEffects` for the entity of `facts` wearing
/// `equipment` (indexed by [`super::EQUIPMENT_ORDER`]).
pub fn run_location_changed(
    world: &mut dyn BlockWorld,
    facts: &EntityFacts,
    equipment: &[ItemStack],
    state: &mut LocationEffectState,
    level_random: &mut dyn EffectRandom,
    entity_random: &mut dyn EffectRandom,
) -> Vec<EnchantOutcome> {
    run_location_changed_filtered(
        world,
        facts,
        equipment,
        None,
        state,
        level_random,
        entity_random,
    )
}

/// `EnchantmentHelper.runLocationChangedEffects(level, current, entity, slot)`
/// (`collectEquipmentChanges`' second loop): the location effects of the one newly
/// equipped `slot` of `equipment`, run at once instead of waiting for a block change.
#[allow(clippy::too_many_arguments, reason = "vanilla's method shape")]
pub fn run_location_changed_slot(
    world: &mut dyn BlockWorld,
    facts: &EntityFacts,
    slot: EquipmentSlot,
    equipment: &[ItemStack],
    state: &mut LocationEffectState,
    level_random: &mut dyn EffectRandom,
    entity_random: &mut dyn EffectRandom,
) -> Vec<EnchantOutcome> {
    run_location_changed_filtered(
        world,
        facts,
        equipment,
        Some(slot),
        state,
        level_random,
        entity_random,
    )
}

#[allow(clippy::too_many_arguments, reason = "vanilla's method shape")]
fn run_location_changed_filtered(
    world: &mut dyn BlockWorld,
    facts: &EntityFacts,
    equipment: &[ItemStack],
    only: Option<EquipmentSlot>,
    state: &mut LocationEffectState,
    level_random: &mut dyn EffectRandom,
    entity_random: &mut dyn EffectRandom,
) -> Vec<EnchantOutcome> {
    let mut out = Vec::new();
    for (slot, stack, enchantment, level) in equipment_enchantments(equipment) {
        if only.is_some_and(|only| only != slot) {
            continue;
        }
        if enchantment.location_changed.is_empty() {
            continue;
        }
        let mut active = state.take(slot, enchantment.id);
        for (index, entry) in enchantment.location_changed.iter().enumerate() {
            let was_active = active.contains(&index);
            let met = {
                let ctx = EffectContext {
                    this: Some(facts),
                    origin: Some(facts.pos),
                    active: Some(was_active),
                    world: Some(world.as_dyn()),
                    ..EffectContext::new(level)
                };
                super::condition::requirements_met(entry.requirements.as_ref(), &ctx, level_random)
            };
            if met {
                if !was_active {
                    active.push(index);
                }
                let item = Item { slot, stack, level };
                changed_block(
                    world,
                    &entry.effect,
                    &item,
                    facts,
                    !was_active,
                    entity_random,
                    &mut out,
                );
            } else if was_active {
                active.retain(|i| *i != index);
                deactivated(&entry.effect, slot, level, &mut out);
            }
        }
        state.put(slot, enchantment.id, active);
    }
    out
}

/// `EnchantmentHelper.stopLocationBasedEffects(stack, entity, slot)`: `stack` left `slot`;
/// every active location effect of its enchantments is deactivated.
pub fn stop_location_based_effects(
    slot: EquipmentSlot,
    stack: &ItemStack,
    state: &mut LocationEffectState,
) -> Vec<EnchantOutcome> {
    let mut out = Vec::new();
    for (enchantment, level) in super::item_enchantments(stack) {
        if !enchantment.matching_slot(slot) {
            continue;
        }
        for index in state.take(slot, enchantment.id) {
            if let Some(entry) = enchantment.location_changed.get(index) {
                deactivated(&entry.effect, slot, level, &mut out);
            }
        }
    }
    out
}

/// `EnchantmentHelper.tickEffects`: the `tick` effects of `equipment` for the entity of
/// `facts` (the entity context: this, level, origin).
pub fn run_tick_effects(
    world: &mut dyn BlockWorld,
    facts: &EntityFacts,
    equipment: &[ItemStack],
    level_random: &mut dyn EffectRandom,
    entity_random: &mut dyn EffectRandom,
) -> Vec<EnchantOutcome> {
    let mut out = Vec::new();
    for (slot, stack, enchantment, level) in equipment_enchantments(equipment) {
        for entry in enchantment.entity_effects("tick") {
            let met = {
                let ctx = EffectContext {
                    this: Some(facts),
                    origin: Some(facts.pos),
                    world: Some(world.as_dyn()),
                    ..EffectContext::new(level)
                };
                super::condition::requirements_met(entry.requirements.as_ref(), &ctx, level_random)
            };
            if met {
                let item = Item { slot, stack, level };
                entity_effect(world, &entry.effect, &item, facts, entity_random, &mut out);
            }
        }
    }
    out
}

/// The enchanted item in use.
struct Item<'a> {
    slot: EquipmentSlot,
    stack: &'a ItemStack,
    level: i32,
}

/// `onChangedBlock`.
fn changed_block(
    world: &mut dyn BlockWorld,
    effect: &LocationEffect,
    item: &Item<'_>,
    facts: &EntityFacts,
    became_active: bool,
    random: &mut dyn EffectRandom,
    out: &mut Vec<EnchantOutcome>,
) {
    match effect {
        LocationEffect::AllOf(effects) => {
            for effect in effects {
                changed_block(world, effect, item, facts, became_active, random, out);
            }
        }
        LocationEffect::Attribute(attribute) => {
            if became_active {
                out.push(EnchantOutcome::AddModifier {
                    attribute: attribute.attribute.clone(),
                    modifier: attribute.modifier(item.level, item.slot.name()),
                });
            }
        }
        LocationEffect::Entity(effect) => entity_effect(world, effect, item, facts, random, out),
    }
}

/// `onDeactivated`.
fn deactivated(
    effect: &LocationEffect,
    slot: EquipmentSlot,
    level: i32,
    out: &mut Vec<EnchantOutcome>,
) {
    match effect {
        LocationEffect::AllOf(effects) => {
            for effect in effects {
                deactivated(effect, slot, level, out);
            }
        }
        LocationEffect::Attribute(attribute) => out.push(EnchantOutcome::RemoveModifier {
            attribute: attribute.attribute.clone(),
            modifier: attribute.modifier(level, slot.name()),
        }),
        LocationEffect::Entity(_) => {}
    }
}

/// `EnchantmentEntityEffect.apply` outside an attack.
fn entity_effect(
    world: &mut dyn BlockWorld,
    effect: &EntityEffect,
    item: &Item<'_>,
    facts: &EntityFacts,
    random: &mut dyn EffectRandom,
    out: &mut Vec<EnchantOutcome>,
) {
    match effect {
        EntityEffect::AllOf(effects) => {
            for effect in effects {
                entity_effect(world, effect, item, facts, random, out);
            }
        }
        EntityEffect::Ignite(duration) => out.push(EnchantOutcome::Ignite {
            seconds: duration.calculate(item.level),
        }),
        EntityEffect::DamageEntity { min, max, kind } => {
            let (min, max) = (min.calculate(item.level), max.calculate(item.level));
            out.push(EnchantOutcome::Damage {
                kind: kind.clone(),
                amount: random.next_float() * (max - min) + min,
            });
        }
        EntityEffect::ChangeItemDamage(amount) => {
            if item.stack.max_damage().is_some() && item.stack.has(ComponentType::DAMAGE) {
                out.push(EnchantOutcome::ItemDamage {
                    slot: item.slot,
                    amount: float_to_int(amount.calculate(item.level)),
                });
            }
        }
        EntityEffect::ReplaceDisk(disk) => {
            // 26.4: a mob's disk replacement obeys `mob_griefing` (Frost Walker on a mob,
            // the sulfur cube's archetypes); a player's or another living entity's does not.
            // 26.3 has no such check.
            let mob = facts.mob;
            if plank_data::game_data::current() != plank_data::GameVersion::V26_4
                || !mob
                || world.context_ref().rules.mob_griefing
            {
                replace_disk(world, facts.entity, disk, item.level, facts.pos);
            }
        }
        EntityEffect::PlaySound(sound) => {
            if !facts.silent && !sound.sounds.is_empty() {
                let last = sound.sounds.len() - 1;
                let index = usize::try_from(item.level - 1).unwrap_or(0).min(last);
                let volume = sound.volume.sample(random);
                let pitch = sound.pitch.sample(random);
                out.push(EnchantOutcome::Sound {
                    sound: sound.sounds[index].clone(),
                    pos: facts.pos,
                    volume,
                    pitch,
                });
            }
        }
        EntityEffect::Deferred(super::effects::DeferredEffect::ApplyMobEffect(effect)) => {
            if let Some((effect_id, duration, amplifier)) = effect.roll(item.level, random) {
                out.push(EnchantOutcome::MobEffect {
                    effect: effect_id,
                    duration,
                    amplifier,
                });
            }
        }
        EntityEffect::ReplaceBlock(effect) => {
            apply_replace_block(world, facts.entity, facts.pos, effect);
        }
        EntityEffect::SetBlockProperties(effect) => {
            apply_set_block_properties(world, facts.entity, facts.pos, effect);
        }
        EntityEffect::SpawnParticles(effect) => {
            let (particle, pos, velocity, speed) = effect.spawn(facts, random);
            out.push(EnchantOutcome::Particles {
                particle,
                pos,
                velocity,
                speed,
            });
        }
        EntityEffect::NoOp(_) | EntityEffect::SummonEntity(_) | EntityEffect::Deferred(_) => {}
    }
}

/// Emits `name` (`trigger_game_event`) for `entity` at the centre of `pos`, with the
/// entity as the context's source (vanilla's `level.gameEvent(entity, event, pos)`).
pub(crate) fn emit_game_event(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
    name: Option<&str>,
    pos: BlockPos,
) {
    if let Some(name) = name
        && let Some(event) = GameEvent::from_name(name)
    {
        world.post_game_event(event, block_center(pos), &GameEventContext::of(entity));
    }
}

/// `ReplaceBlock.apply`: the block at the entity's block plus the offset is replaced by
/// the state (`setBlockAndUpdate`) when the predicate passes; the game event is emitted
/// there by `entity` when the block changed.
pub fn apply_replace_block(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
    position: Vec3,
    effect: &ReplaceBlock,
) {
    let base = block_containing(position);
    let pos = BlockPos::new(
        base.x + effect.offset[0],
        base.y + effect.offset[1],
        base.z + effect.offset[2],
    );
    if effect
        .predicate
        .as_ref()
        .is_some_and(|predicate| !block_test(world.as_dyn(), predicate, pos))
    {
        return;
    }
    let old = world.state(pos);
    if world.set_block_default(pos, effect.state, UpdateFlags::ALL) && world.state(pos) != old {
        emit_game_event(world, entity, effect.game_event.as_deref(), pos);
    }
}

/// `SetBlockProperties.apply`: the block at the entity's block plus the offset gets the
/// property map applied (unknown names and invalid values are ignored); when it changed
/// and was set, the game event is emitted there by `entity`.
pub fn apply_set_block_properties(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
    position: Vec3,
    effect: &SetBlockProperties,
) {
    let base = block_containing(position);
    let pos = BlockPos::new(
        base.x + effect.offset[0],
        base.y + effect.offset[1],
        base.z + effect.offset[2],
    );
    let state = world.state(pos);
    let mut modified = state;
    for (name, value) in &effect.properties {
        modified = crate::blocks::families::state::with(modified, name, value);
    }
    if modified != state && world.set_block_default(pos, modified, UpdateFlags::ALL) {
        emit_game_event(world, entity, effect.game_event.as_deref(), pos);
    }
}

/// `ReplaceDisk.apply`: around the entity's block plus the offset, every position of the
/// layer (x fastest, then y, then z, as `BlockPos.betweenClosed` walks) whose centre lies
/// within the radius of the entity laterally and that passes the predicate gets the state with
/// `setBlockAndUpdate` (frosted ice then schedules its own tick); `trigger_game_event` is
/// emitted by `entity` at each replaced block.
pub fn replace_disk(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
    disk: &ReplaceDisk,
    level: i32,
    pos: Vec3,
) {
    let base = block_containing(pos);
    let center = BlockPos::new(
        base.x + disk.offset[0],
        base.y + disk.offset[1],
        base.z + disk.offset[2],
    );
    let radius = float_to_int(disk.radius.calculate(level));
    let height = float_to_int(disk.height.calculate(level));
    let (low_y, high_y) = {
        let other = center.y + (height - 1).min(0);
        (other.min(center.y), other.max(center.y))
    };
    let radius_sq = f64::from(radius) * f64::from(radius);
    for z in center.z - radius..=center.z + radius {
        for y in low_y..=high_y {
            for x in center.x - radius..=center.x + radius {
                let at = BlockPos::new(x, y, z);
                let dx = f64::from(x) + 0.5 - pos.x;
                let dz = f64::from(z) + 0.5 - pos.z;
                if dx * dx + dz * dz >= radius_sq {
                    continue;
                }
                if disk
                    .predicate
                    .as_ref()
                    .is_some_and(|predicate| !block_test(world.as_dyn(), predicate, at))
                {
                    continue;
                }
                let old = world.state(at);
                if world.set_block_default(at, disk.state, UpdateFlags::ALL)
                    && world.state(at) != old
                {
                    emit_game_event(world, entity, disk.game_event.as_deref(), at);
                }
            }
        }
    }
}

/// `BlockPredicate.test(level, pos)`.
pub fn block_test(world: &dyn BlockWorld, test: &BlockTest, pos: BlockPos) -> bool {
    let shifted =
        |offset: &[i32; 3]| BlockPos::new(pos.x + offset[0], pos.y + offset[1], pos.z + offset[2]);
    let index =
        |state: u16| plank_data::blocks::block_index(state).and_then(|i| u32::try_from(i).ok());
    match test {
        BlockTest::AllOf(tests) => tests.iter().all(|t| block_test(world, t, pos)),
        BlockTest::AnyOf(tests) => tests.iter().any(|t| block_test(world, t, pos)),
        BlockTest::Not(inner) => !block_test(world, inner, pos),
        BlockTest::True => true,
        BlockTest::MatchingBlockTag { offset, tag } => {
            index(world.state(shifted(offset))).is_some_and(|id| tag.contains(id))
        }
        BlockTest::MatchingBlocks { offset, blocks } => {
            index(world.state(shifted(offset))).is_some_and(|id| blocks.contains(id))
        }
        BlockTest::MatchingFluids {
            offset,
            fluids,
            state: properties,
        } => {
            let block_state = world.state(shifted(offset));
            let fluid = crate::fluids::state::fluid_state(block_state);
            let id_matches = if plank_data::game_data::current() == plank_data::GameVersion::V26_3 {
                // 26.3's fluid types are separate (water, flowing water, ...): the old
                // type-based match is kept for 26.3 sessions.
                let kind = plank_data::physics::state(block_state)
                    .map_or(plank_data::physics::Fluid::Empty, |p| p.fluid);
                fluid_id(kind).is_some_and(|id| fluids.contains(id))
            } else {
                fluids.contains(fluid.fluid)
            };
            id_matches && fluid_properties_match(fluid, properties)
        }
        BlockTest::Unobstructed { offset } => {
            let at = shifted(offset);
            let (x, y, z) = (f64::from(at.x), f64::from(at.y), f64::from(at.z));
            let aabb: Aabb = [x, y, z, x + 1.0, y + 1.0, z + 1.0];
            !world.obstructing(&aabb)
        }
    }
}

/// The `minecraft:fluid` id of a fluid state's type.
fn fluid_id(fluid: plank_data::physics::Fluid) -> Option<u32> {
    use plank_data::physics::Fluid;
    let name = match fluid {
        Fluid::Empty => "minecraft:empty",
        Fluid::Water => "minecraft:water",
        Fluid::FlowingWater => "minecraft:flowing_water",
        Fluid::Lava => "minecraft:lava",
        Fluid::FlowingLava => "minecraft:flowing_lava",
    };
    plank_items::registry::id_of("minecraft:fluid", name)
}

/// Whether `stack` is the ominous banner, by its full item details (the same item with the
/// same components as the instance a raid hands its leaders).
fn is_ominous_banner(stack: &ItemStack) -> bool {
    static BANNER: std::sync::OnceLock<ItemStack> = std::sync::OnceLock::new();
    if stack.is_empty() {
        return false;
    }
    let banner = BANNER.get_or_init(crate::entity::mob::kinds::illager::ominous_banner);
    stack.is_same_item_same_components(banner)
}

/// The facts of a player from what the server knows of it, the vehicle left out.
#[allow(
    clippy::fn_params_excessive_bools,
    clippy::too_many_arguments,
    reason = "one value per state the predicates read"
)]
pub fn player_entity_facts(
    entity_id: i32,
    feet: Vec3,
    bounding_box: [f64; 6],
    on_ground: bool,
    crouching: bool,
    flying: bool,
    game_mode: plank_types::GameMode,
    input: crate::entity::riding::RideInput,
) -> EntityFacts {
    let mut facts = EntityFacts::at(EntityRef::Player(entity_id), feet);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a bounding box span as a float width"
    )]
    let (w, h) = (
        (bounding_box[3] - bounding_box[0]) as f32,
        (bounding_box[4] - bounding_box[1]) as f32,
    );
    facts.bb_width = w;
    facts.bb_height = h;
    facts.on_ground = on_ground;
    facts.crouching = crouching;
    facts.abilities_flying = flying;
    facts.player = Some(PlayerFactsPart {
        game_mode,
        food_level: 20,
        saturation: 5.0,
        experience_level: 0,
        input,
    });
    facts
}

/// The facts of `entity` the world knows: a player from [`BlockWorld::players`] (position,
/// ground, sneaking, creative flight, game mode), a stored entity from the entity store.
pub fn facts_from_world(world: &dyn BlockWorld, entity: EntityRef) -> Option<EntityFacts> {
    match entity {
        EntityRef::Player(id) => {
            let player = world.players().iter().find(|p| p.entity_id == id)?;
            let mut facts = player_entity_facts(
                id,
                player.feet,
                player.bounding_box,
                player.on_ground,
                player.sneaking,
                player.creative_flying,
                player.game_mode,
                player.input,
            );
            facts.silent = player.silent;
            facts.known_movement = crate::entity::riding::player_known_movement(
                world,
                player.entity_id,
                player.vehicle,
                player.known_movement,
            );
            if let Some(vehicle) = player.vehicle {
                facts.vehicle = facts_from_world(world, EntityRef::Stored(vehicle)).map(Box::new);
            }
            Some(facts)
        }
        EntityRef::Stored(id) => {
            let stored = world.context_ref().entities.get(id)?;
            let base = &stored.base;
            let mut facts = EntityFacts::at(entity, base.pos);
            facts.type_id = u32::try_from(base.type_id).ok();
            facts.on_ground = base.on_ground;
            facts.on_fire = base.remaining_fire_ticks > 0;
            facts.silent = base.silent;
            facts.known_movement = crate::entity::riding::known_movement(world, id);
            facts.bb_width = base.width;
            facts.bb_height = base.height;
            facts.fall_distance = base.fall_distance;
            facts.tick_count = base.tick_count;
            facts.in_water = base.physics.in_water;
            if let crate::entity::EntityKind::Mob(mob) = &stored.kind {
                facts.mob = true;
                // M11a: a mob's baby flag and equipment (Smite and Bane match its type, loot
                // conditions its fire, hands and age).
                facts.baby = mob.is_baby();
                if let crate::entity::mob::species::Species::Sheep(sheep) = &mob.species {
                    facts.sheep = Some((sheep.color, sheep.sheared));
                }
                if let crate::entity::mob::species::Species::Frog(frog) = &mob.species {
                    facts.frog_variant = Some(frog.variant);
                }
                if let crate::entity::mob::species::Species::Chicken(chicken) = &mob.species {
                    facts.chicken_variant = Some(chicken.variant);
                }
                if let crate::entity::mob::species::Species::Mooshroom(data) = &mob.species {
                    facts.mooshroom_variant = Some(data.variant.name());
                }
                facts.cube_size = mob.species.cube().map(|cube| cube.size);
                if let Some(raider) = mob.species.raider() {
                    // `Raider.isCaptain`: a patrol leader wearing the ominous banner.
                    // `Raider.hasRaid`: a current raid, or one near its position.
                    let head = mob.mob.equipment.get(EquipmentSlot::Head);
                    let captain = raider.patrol_leader && is_ominous_banner(head);
                    let nearby = world.raid_store().is_some_and(|store| {
                        store
                            .get_nearby_raid(
                                block_containing(base.pos),
                                crate::village::raid::VALID_RAID_RADIUS_SQR,
                            )
                            .is_some()
                    });
                    facts.raider = Some((raider.raid.is_some() || nearby, captain));
                }
                facts.equipment = super::EQUIPMENT_ORDER
                    .iter()
                    .map(|slot| (*slot, mob.mob.equipment.get(*slot).clone()))
                    .filter(|(_, stack)| !stack.is_empty())
                    .collect();
            }
            // `Entity.getVehicle`: the stored record it rides, facts and all.
            if let Some(vehicle) = base.vehicle {
                facts.vehicle = facts_from_world(world, EntityRef::Stored(vehicle)).map(Box::new);
            }
            Some(facts)
        }
    }
}

/// Runs `body` with the level's entity random taken out of the world.
fn with_entity_random<T>(
    world: &mut dyn BlockWorld,
    body: impl FnOnce(&mut dyn BlockWorld, &mut JavaRandom) -> T,
) -> T {
    let mut random = std::mem::replace(&mut world.context().entity_random, JavaRandom::new(0));
    let out = body(world, &mut random);
    world.context().entity_random = random;
    out
}

/// Runs `body` with the level's level random (cloned out and put back): the requirements'
/// random outside an attack, where the entity random is already taken out.
pub(crate) fn with_level_random<T>(
    world: &mut dyn BlockWorld,
    body: impl FnOnce(&mut dyn BlockWorld, &mut dyn EffectRandom) -> T,
) -> T {
    let mut level = world.context().random.clone();
    let out = body(world, &mut SourceRandom(&mut level));
    world.context().random = level;
    out
}

/// Pushes the sounds and particles of `outcomes` as world events (a player's sounds are in
/// the `players` category, other entities' in `neutral`).
fn push_sounds(world: &mut dyn BlockWorld, entity: EntityRef, outcomes: &[EnchantOutcome]) {
    for outcome in outcomes {
        match outcome {
            EnchantOutcome::Sound {
                sound,
                pos,
                volume,
                pitch,
            } => {
                if let Some(id) = plank_items::registry::id_of("minecraft:sound_event", sound) {
                    let source = if entity.is_player() {
                        SoundSource::Players
                    } else {
                        SoundSource::Neutral
                    };
                    world.context().events.push(WorldEvent::Sound {
                        sound: id,
                        source,
                        pos: [pos.x, pos.y, pos.z],
                        volume: *volume,
                        pitch: *pitch,
                        except: None,
                    });
                }
            }
            EnchantOutcome::Particles {
                particle,
                pos,
                velocity,
                speed,
            } => push_particles(world, *particle, *pos, *velocity, *speed),
            _ => {}
        }
    }
}

/// Pushes one `spawn_particles` burst as a [`WorldEvent::Particles`] (count 0: one particle
/// whose motion is `velocity`; the speed on every axis).
pub(crate) fn push_particles(
    world: &mut dyn BlockWorld,
    particle: crate::world::events::Particle,
    pos: [f64; 3],
    velocity: [f32; 3],
    speed: f32,
) {
    world.context().events.push(WorldEvent::Particles {
        particle,
        override_limiter: false,
        always_show: false,
        pos,
        dist: velocity,
        max_speed: [speed; 3],
        count: 0,
    });
}

/// `EnchantmentHelper.runLocationChangedEffects` for `entity` wearing `equipment`: the
/// stateless form (see the module documentation).
pub fn location_changed(world: &mut dyn BlockWorld, entity: EntityRef, equipment: &[ItemStack]) {
    let Some(facts) = facts_from_world(world.as_dyn(), entity) else {
        return;
    };
    let outcomes = with_entity_random(world, |world, random| {
        with_level_random(world, |world, level_random| {
            let mut state = LocationEffectState::default();
            run_location_changed(world, &facts, equipment, &mut state, level_random, random)
        })
    });
    push_sounds(world, entity, &outcomes);
}

/// `EnchantmentHelper.tickEffects` for `entity` wearing `equipment`: the stateless form (see
/// the module documentation).
pub fn tick_effects(world: &mut dyn BlockWorld, entity: EntityRef, equipment: &[ItemStack]) {
    let Some(facts) = facts_from_world(world.as_dyn(), entity) else {
        return;
    };
    let outcomes = with_entity_random(world, |world, random| {
        with_level_random(world, |world, level_random| {
            run_tick_effects(world, &facts, equipment, level_random, random)
        })
    });
    push_sounds(world, entity, &outcomes);
}
