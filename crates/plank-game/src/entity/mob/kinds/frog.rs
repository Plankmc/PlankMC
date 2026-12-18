//! `minecraft:frog` (M11d FR): the species data and the frog half delivered by this
//! package.
//!
//! **Record** ([`FrogData`]): the `minecraft:frog_variant` key (`temperate` by default).
//! The frog is an `Animal`: its `Age`, `ForcedAge`, `AgeLocked` and `InLove` fields live
//! in the shared ageable state, and its brain memories belong to the AI.
//!
//! **Synched values** ([`sync_data`]): `DATA_VARIANT_ID` as the registry id in a varint;
//! the default `temperate` stays unset. `DATA_TONGUE_TARGET_ID` is the tongue behavior's
//! (not delivered in this half).
//!
//! **Spawn** (`Hooks::finalize`): the variant is picked from the level random `L` by the
//! registry's spawn conditions (cold, warm or temperate by biome), then the ageable part
//! and `Mob`'s part. `check_spawn_rules` needs `#minecraft:frogs_spawnable_on` below and
//! bright enough (a trial spawner ignores the light).
//!
//! Out of scope here, left to the brain half: the frog brain activities, long jump,
//! croak, tongue attack and froglight, and laying frogspawn after breeding.
use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::LivingFacts;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{EntityKind, EntityRef};

/// The `minecraft:frog_variant` registry.
pub const VARIANT_REGISTRY: &str = "minecraft:frog_variant";
/// `FrogVariants.TEMPERATE`: the default variant.
pub const DEFAULT_VARIANT: &str = "minecraft:temperate";

/// `Frog`'s fields: the variant and the tongue target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrogData {
    /// `variant`: a `minecraft:frog_variant` registry key.
    pub variant: &'static str,
    /// `DATA_TONGUE_TARGET_ID`: the entity the tongue holds (synched only, never saved).
    pub tongue_target: Option<i32>,
}

impl Default for FrogData {
    fn default() -> Self {
        Self {
            variant: DEFAULT_VARIANT,
            tongue_target: None,
        }
    }
}

impl FrogData {
    /// `readAdditionalSaveData`: the `variant` key (an unknown name keeps the current
    /// variant, as the codec's registry holder read does).
    pub fn load(&mut self, nbt: &Compound) {
        let Some(name) = nbt.string("variant") else {
            return;
        };
        let name = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        if let Some(found) =
            plank_data::registry::synced_registry(VARIANT_REGISTRY).and_then(|registry| {
                registry
                    .entries
                    .iter()
                    .find(|entry| **entry == name.as_str())
            })
        {
            self.variant = found;
        }
    }

    /// `addAdditionalSaveData`: the `variant` key.
    pub fn save(&self, out: &mut Compound) {
        out.insert("variant", Tag::String(self.variant.to_owned()));
    }
}

/// `Frog`'s hooks: FR overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        yaw: f32,
    ) {
        let _ = yaw;
        finalize(fin, group, pos);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        ai::register_goals(ai, type_id);
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        custom_server_ai_step(cx, brain);
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        let _ = (cx, partner);
        // A frog has no child: the mother becomes pregnant and lays frogspawn instead.
        super::super::breeding::BreedOffspring::None
    }

    fn on_bred(&self, cx: &mut MobCtx<'_>, partner: i32, child: Option<i32>) {
        become_pregnant(cx, partner, child);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["variant"];

/// Writes a frog's synched values into `data`: the variant's registry id and the tongue
/// target (an optional unsigned int: `id + 1` as a varint, 0 for none); the defaults stay
/// unset.
pub fn sync_data(type_id: i32, frog: &FrogData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_VARIANT_ID") {
        if frog.variant == DEFAULT_VARIANT {
            data.reset(slot);
        } else {
            match plank_data::registry::synced_registry(VARIANT_REGISTRY)
                .and_then(|registry| registry.id_of(frog.variant))
            {
                Some(id) => data.set(slot, DataValue::Encoded(super::cat::varint(id))),
                None => data.reset(slot),
            }
        }
    }
    if let Some(slot) = index(type_id, "DATA_TONGUE_TARGET_ID") {
        match frog.tongue_target {
            Some(id) => data.set(
                slot,
                DataValue::Encoded(super::cat::varint(u32::try_from(id).unwrap_or(0) + 1)),
            ),
            None => data.reset(slot),
        }
    }
}

/// `setTongueTarget(entity)`: the tongue target in the species data and its synched value.
pub fn set_tongue_target(cx: &mut MobCtx<'_>, target: Option<i32>) {
    let type_id = cx.type_id();
    let Some(entity) = cx.world.context().entities.get_mut(cx.id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Species::Frog(data) = &mut mob.species else {
        return;
    };
    data.tongue_target = target;
    sync_data(type_id, data, &mut entity.base.data);
}

/// `Frog.finalizeSpawn`: the variant by the biome's spawn conditions from `L`, then the
/// ageable part and `Mob`'s part.
fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData, pos: Vec3) {
    let block = crate::entity::ai::goal::target::block_of(pos);
    let moon_brightness = fin.world.context_ref().environment.moon_brightness;
    let biome_id = crate::environment::biome_zoom::biome_at(&*fin.world, block);
    let biome = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(biome_id))
        .unwrap_or("minecraft:plains");
    let variant = pick_variant(biome, moon_brightness, fin.l());
    if let Species::Frog(frog) = &mut fin.mob.species {
        frog.variant = variant;
    }
    // `FrogAi.initMemories(this, level.getRandom())`.
    let cooldown = fin
        .l()
        .next_int_bounded(ai::TIME_BETWEEN_LONG_JUMPS.1 - ai::TIME_BETWEEN_LONG_JUMPS.0 + 1)
        + ai::TIME_BETWEEN_LONG_JUMPS.0;
    if let Some(ai) = fin.mob.ai.as_deref_mut()
        && let Some(brain) = ai.brain.as_deref_mut()
    {
        brain.memories.set(
            crate::entity::ai::brain::memory::MemoryId::LongJumpCooldownTicks,
            crate::entity::ai::brain::memory::MemoryValue::Int(cooldown),
        );
    }
    fin.ageable(group);
    fin.mob_part();
}

/// `VariantUtils.selectVariantToSpawn` for the frog registry at `biome`: the variant of the
/// highest-priority matching spawn condition, one uniform draw over the survivors.
pub fn pick_variant(
    biome: &str,
    moon_brightness: f32,
    random: &mut dyn crate::loot::random::RandomSource,
) -> &'static str {
    let context = super::super::variant::VariantContext {
        biome,
        structure: None,
        moon_brightness,
    };
    super::super::variant::pick(VARIANT_REGISTRY, &context, random).unwrap_or(DEFAULT_VARIANT)
}

/// `Frog.checkFrogSpawnRules`: `#minecraft:frogs_spawnable_on` below and raw brightness
/// above 8 (a trial spawner skips the light).
pub fn check_spawn_rules(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::blocks::families::state::in_tag(world.state(below), "minecraft:frogs_spawnable_on")
        && (matches!(reason, crate::hooks::SpawnReason::TrialSpawner)
            || crate::world::light::raw_brightness(world, pos, 0) > 8)
}

/// The mob's sound events: the frog's ambient, hurt and death.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let _ = mob;
    MobSoundSet {
        ambient: sound_id("minecraft:entity.frog.ambient"),
        hurt: sound_id("minecraft:entity.frog.hurt"),
        death: sound_id("minecraft:entity.frog.death"),
        step: None,
    }
}

/// `Frog.playEatingSound`: `level.playSound(null, this, FROG_EAT, NEUTRAL, 2.0, 1.0)` —
/// a sound-entity event on the frog, heard by everyone (a silent frog too, as the level
/// call does not check the silent flag), with no entity-random draws.
pub fn play_eating_sound(cx: &mut MobCtx<'_>) {
    if let Some(sound) = sound_id("minecraft:entity.frog.eat") {
        let entity = cx.id;
        cx.world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::SoundEntity {
                sound,
                source: crate::world::events::SoundSource::Neutral,
                entity,
                volume: 2.0,
                pitch: 1.0,
                except: None,
            });
    }
}

/// `isFood`: `#minecraft:frog_food`.
pub fn is_food(item: ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:frog_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `Frog.canEat(entity)`: a cube mob whose size is not 1 cannot be eaten, else the
/// `#minecraft:frog_food` entity type tag decides.
pub fn can_eat(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    let cube_size = match target.entity {
        EntityRef::Stored(id) => {
            cx.world
                .context_ref()
                .entities
                .get(id)
                .and_then(|entity| match &entity.kind {
                    EntityKind::Mob(mob) => mob.species.cube().map(|cube| cube.size),
                    _ => None,
                })
        }
        EntityRef::Player(_) => None,
    };
    if cube_size.is_some_and(|size| size != 1) {
        return false;
    }
    let type_id = u32::try_from(target.type_id).unwrap_or(u32::MAX);
    plank_data::tags::registry_tag("minecraft:entity_type", "minecraft:frog_food")
        .is_some_and(|tag| tag.contains(type_id))
}

/// The froglight a frog of `variant` drops when its tongue eats a magma cube. The variant to
/// light mapping is the wiki's, not checked against the jar: cold verdant, warm pearlescent,
/// temperate ochre.
pub fn froglight(variant: &str) -> &'static str {
    match variant {
        "minecraft:cold" => "minecraft:verdant_froglight",
        "minecraft:warm" => "minecraft:pearlescent_froglight",
        _ => "minecraft:ochre_froglight",
    }
}

/// `Frog.spawnChildFromBreeding`: no child, the mother gets the `is_pregnant` memory (the
/// `lay_spawn` brain activity then places the frogspawn near water and erases it). The AI is
/// detached during the breeding behavior, so the memory goes through its inbox and is
/// visible from the next brain tick.
pub fn become_pregnant(cx: &mut MobCtx<'_>, _partner: i32, child: Option<i32>) {
    if child.is_some() {
        return;
    }
    cx.mob_mut()
        .mob
        .ai_inbox
        .push(crate::entity::mob::state::AiNote::SetMemory(
            crate::entity::ai::brain::memory::MemoryId::IsPregnant,
            crate::entity::ai::brain::memory::MemoryValue::Bool(true),
            None,
        ));
}

/// `Frog.customServerAiStep`: the brain tick, then the activity update.
pub fn custom_server_ai_step(
    cx: &mut crate::entity::ai::AiCx<'_, '_>,
    brain: Option<&mut crate::entity::ai::brain::Brain>,
) {
    if let Some(brain) = brain {
        brain.tick(cx);
        ai::update_activity(brain);
    }
}

#[cfg(test)]
#[path = "frog/tests.rs"]
mod tests;

#[path = "frog/ai.rs"]
mod ai;
