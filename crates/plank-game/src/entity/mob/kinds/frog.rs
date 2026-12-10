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
use crate::entity::data::{DataValue, SynchedData, index};

/// The `minecraft:frog_variant` registry.
pub const VARIANT_REGISTRY: &str = "minecraft:frog_variant";
/// `FrogVariants.TEMPERATE`: the default variant.
pub const DEFAULT_VARIANT: &str = "minecraft:temperate";

/// `Frog`'s fields: the variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrogData {
    /// `variant`: a `minecraft:frog_variant` registry key.
    pub variant: &'static str,
}

impl Default for FrogData {
    fn default() -> Self {
        Self {
            variant: DEFAULT_VARIANT,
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

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        let _ = (cx, partner);
        // A frog has no child: the breeding lays frogspawn instead.
        super::super::breeding::BreedOffspring::None
    }

    fn on_bred(&self, cx: &mut MobCtx<'_>, partner: i32, child: Option<i32>) {
        lay_frogspawn(cx, partner, child);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["variant"];

/// Writes a frog's synched values into `data`: the variant's registry id, the default
/// left unset.
pub fn sync_data(type_id: i32, frog: &FrogData, data: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_VARIANT_ID") else {
        return;
    };
    if frog.variant == DEFAULT_VARIANT {
        data.reset(slot);
        return;
    }
    match plank_data::registry::synced_registry(VARIANT_REGISTRY)
        .and_then(|registry| registry.id_of(frog.variant))
    {
        Some(id) => data.set(slot, DataValue::Encoded(super::cat::varint(id))),
        None => data.reset(slot),
    }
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

/// `isFood`: `#minecraft:frog_food`.
pub fn is_food(item: ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:frog_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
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

/// The breeding of a frog: no child, the mother lays frogspawn on a water surface near land
/// (`TryLaySpawnOnWaterNearLand`; the brain walk to the water is not delivered, so this runs
/// at the breeding position instead, a known difference). The block is placed with a full
/// update (its `onPlace` schedules the hatch) and `frog.lay_spawn` plays.
pub fn lay_frogspawn(cx: &mut MobCtx<'_>, _partner: i32, child: Option<i32>) {
    if child.is_some() {
        return;
    }
    let around = cx.base().block_pos();
    let Some(spot) = water_surface_near_land(cx.world.as_dyn(), around) else {
        return;
    };
    let Some(state) = plank_data::blocks::default_state("minecraft:frogspawn") else {
        return;
    };
    cx.world
        .set_block_default(spot, state, crate::world::flags::UpdateFlags::ALL);
    if let Some(sound) = crate::blocks::sign::sound_id("minecraft:entity.frog.lay_spawn") {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// The water surface near land around `around`: the first air block (scanning the feet level,
/// one above, one below; then x, z) with water below and a solid horizontal neighbour
/// (reconstructed from `TryLaySpawnOnWaterNearLand`).
fn water_surface_near_land(
    world: &dyn crate::world::BlockWorld,
    around: plank_types::BlockPos,
) -> Option<plank_types::BlockPos> {
    let solid = |at: plank_types::BlockPos| {
        let state = world.state(at);
        !plank_data::blocks::is_air(state) && crate::fluids::state::fluid_state(state).is_empty()
    };
    for y in [around.y, around.y + 1, around.y - 1] {
        for x in (around.x - 1)..=(around.x + 1) {
            for z in (around.z - 1)..=(around.z + 1) {
                let pos = plank_types::BlockPos::new(x, y, z);
                if !plank_data::blocks::is_air(world.state(pos)) {
                    continue;
                }
                let below = plank_types::BlockPos::new(x, y - 1, z);
                if !crate::fluids::state::fluid_state(world.state(below)).is_water() {
                    continue;
                }
                let land = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|&(dx, dz)| solid(plank_types::BlockPos::new(x + dx, y, z + dz)));
                if land {
                    return Some(pos);
                }
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "frog/tests.rs"]
mod tests;
