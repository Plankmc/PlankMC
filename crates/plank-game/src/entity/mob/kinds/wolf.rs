//! `minecraft:wolf` (M11d WF): the kind's state, codec, synched values, spawn variants,
//! taming/sitting/collar/heal interaction and sounds.
//!
//! **Saved keys** ([`WolfData`]): the tamable base's `Owner` and `Sitting` (through
//! [`TameData`]), `CollarColor` (a byte, the legacy dye id, red 14 by default), `variant`
//! and `sound_variant` (registry key strings). The persistent anger keys belong to the
//! shared anger module.
//!
//! **Synched values** ([`sync_data`]): the tamable flags byte (bit 1 in-sitting-pose, bit 4
//! tame), the collar colour int, and the wolf variant and sound variant holder ids as
//! varints; a value equal to its slot's default stays unset.
//!
//! **Spawn** ([`Hooks::finalize`]): the wolf variant is picked by spawn-condition priority
//! from the level random `L` (one bounded draw even for a single survivor), then the sound
//! variant uniformly from `L`, then the ageable part with the pack group data
//! (`shouldSpawnBaby` false: no baby roll) and `Mob`'s part.
//!
//! **Interaction** ([`interact`]): the wolf's own items (bone taming, collar dye, meat
//! healing) and the sitting toggle of an owned wolf.
//!
//! Out of scope here: the shared tame goals (`ai/goal/tame.rs`), anger, armour, breeding and
//! the oracle digest lines.

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::super::species::{
    CLASSIC, DEFAULT_COLLAR, PALE, Species, WOLF_SOUND_VARIANTS, WOLF_VARIANTS,
};
use super::super::tame::TameData;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::hooks::TargetReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;

/// `Wolf`'s fields: the tamable base, the collar, the variant and the sound variant.
#[derive(Debug, Clone, PartialEq)]
pub struct WolfData {
    /// `TamableAnimal`: `Owner` and `Sitting`.
    pub tame: TameData,
    /// `CollarColor`: the dye id (0 to 15; red 14 by default).
    pub collar: u8,
    /// The `minecraft:wolf_variant` key (`pale` by default).
    pub variant: &'static str,
    /// The `minecraft:wolf_sound_variant` key (`classic` by default).
    pub sound_variant: &'static str,
}

impl Default for WolfData {
    fn default() -> Self {
        Self {
            tame: TameData::default(),
            collar: DEFAULT_COLLAR,
            variant: PALE,
            sound_variant: CLASSIC,
        }
    }
}

impl WolfData {
    /// `readAdditionalSaveData`: the tamable base, then `variant`, `CollarColor` and
    /// `sound_variant` (the last only when the registry holds it).
    pub fn load(&mut self, nbt: &Compound) {
        self.tame.load(nbt);
        read_variant(nbt, "variant", WOLF_VARIANTS, &mut self.variant);
        // `DyeColor.byId`: an id outside 0..15 is the first colour (white).
        self.collar = match nbt.byte("CollarColor") {
            Some(id) => match id.to_ne_bytes()[0] {
                color if color < 16 => color,
                _ => 0,
            },
            None => DEFAULT_COLLAR,
        };
        read_variant(
            nbt,
            "sound_variant",
            WOLF_SOUND_VARIANTS,
            &mut self.sound_variant,
        );
    }

    /// `addAdditionalSaveData`: the tamable base, then `CollarColor`, `variant` and
    /// `sound_variant` in the source order.
    pub fn save(&self, out: &mut Compound) {
        self.tame.save(out);
        out.insert("CollarColor", Tag::Byte(self.collar.cast_signed()));
        out.insert("variant", Tag::String(self.variant.to_owned()));
        out.insert("sound_variant", Tag::String(self.sound_variant.to_owned()));
    }
}

/// Reads a variant key: a known registry name replaces `current`, anything else keeps it.
fn read_variant(nbt: &Compound, key: &str, known: &[&'static str], current: &mut &'static str) {
    let Some(name) = nbt.string(key) else {
        return;
    };
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    if let Some(found) = known.iter().find(|entry| **entry == name) {
        *current = found;
    }
}

/// `Wolf`'s hooks: WF overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn finalize(
        &self,
        fin: &mut super::super::spawn::Finalize<'_, '_>,
        group: &mut super::super::spawn::SpawnGroupData,
        pos: Vec3,
        yaw: f32,
    ) {
        let _ = yaw;
        // The pack group data is created here (`WolfPackData`, `shouldSpawnBaby` false), so
        // the ageable part draws no baby roll. The variant is not shared between the
        // members of one pack: each wolf draws its own (a known difference).
        group.ageable = Some(super::super::spawn::AgeableGroup {
            should_spawn_baby: false,
            ..super::super::spawn::AgeableGroup::default()
        });
        let block = block_pos(pos);
        let variant = {
            let moon_brightness = fin.world.context_ref().environment.moon_brightness;
            let biome_id = crate::environment::biome_zoom::biome_at(&*fin.world, block);
            let biome = plank_data::registry::synced_registry("minecraft:worldgen/biome")
                .and_then(|registry| registry.entry(biome_id))
                .unwrap_or("minecraft:plains");
            let context = super::super::variant::VariantContext {
                biome,
                structure: None,
                moon_brightness,
            };
            super::super::variant::pick("minecraft:wolf_variant", &context, fin.l()).unwrap_or(PALE)
        };
        let bound = i32::try_from(WOLF_SOUND_VARIANTS.len()).unwrap_or(1);
        let sound =
            WOLF_SOUND_VARIANTS[usize::try_from(fin.l().next_int_bounded(bound)).unwrap_or(0)];
        if let Species::Wolf(wolf) = &mut fin.mob.species {
            wolf.variant = variant;
            wolf.sound_variant = sound;
        }
        fin.ageable(group);
        fin.mob_part();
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

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds(mob)
    }

    fn can_attack(&self, cx: &MobCtx<'_>, target: &crate::entity::ai::LivingFacts) -> bool {
        match &cx.mob().species {
            Species::Wolf(wolf) => wolf.tame.can_attack(cx, target),
            _ => crate::entity::ai::targeting::can_attack(cx, target),
        }
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "Owner",
    "Sitting",
    "CollarColor",
    "variant",
    "sound_variant",
];

/// Writes a wolf's synched values into `data`: the tamable flags, the collar, the variant
/// and the sound variant (registry holder ids); defaults stay unset.
pub fn sync_data(type_id: i32, wolf: &WolfData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_FLAGS_ID") {
        let flags = u8::from(wolf.tame.sitting) | (u8::from(wolf.tame.tame) << 2);
        if flags == 0 {
            data.reset(slot);
        } else {
            data.set(slot, DataValue::Byte(flags));
        }
    }
    if let Some(slot) = index(type_id, "DATA_COLLAR_COLOR") {
        if wolf.collar == DEFAULT_COLLAR {
            data.reset(slot);
        } else {
            data.set(slot, DataValue::Int(i32::from(wolf.collar)));
        }
    }
    for (name, value, registry, default) in [
        ("DATA_VARIANT_ID", wolf.variant, WOLF_VARIANTS, PALE),
        (
            "DATA_SOUND_VARIANT_ID",
            wolf.sound_variant,
            WOLF_SOUND_VARIANTS,
            CLASSIC,
        ),
    ] {
        let Some(slot) = index(type_id, name) else {
            continue;
        };
        match registry.iter().position(|entry| *entry == value) {
            Some(id) if value != default => {
                data.set(slot, DataValue::Encoded(super::cow::varint(id)));
            }
            _ => data.reset(slot),
        }
    }
}

/// `checkWolfSpawnRules`: the block below is in `#minecraft:wolves_spawnable_on` and the
/// position is bright enough to spawn (a trial spawner ignores the light).
pub fn check_spawn_rules(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::blocks::families::state::in_tag(world.state(below), "minecraft:wolves_spawnable_on")
        && (matches!(reason, crate::hooks::SpawnReason::TrialSpawner)
            || crate::world::light::raw_brightness(world, pos, 0) > 8)
}

/// `Wolf.mobInteract`: see the module documentation.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    let Some(mut wolf) = wolf_data(cx) else {
        return InteractionResult::Pass;
    };
    let owner = EntityRef::Player(player);
    let owned = wolf.tame.is_owned_by_entity(cx, owner);
    if wolf.tame.tame {
        let max = cx.mob().living.max_health();
        if is_food(item) && cx.mob().living.health < max {
            let heal = 2.0 * nutrition(item);
            let health = cx.mob().living.health;
            cx.mob_mut().living.health = (health + heal).min(max);
            play_eating_sound(cx);
            return InteractionResult::Success(crate::interaction::use_on::SwingSource::Client);
        }
        if !item_tagged(item, "minecraft:wolf_collar_dyes") || !owned {
            if owned {
                wolf.tame.sitting = !wolf.tame.sitting;
                set_wolf_data(cx, &wolf);
                cx.mob_mut().mob.body.jumping = false;
                stop_navigation(cx);
                cx.set_target(None, TargetReason::Unknown);
                return InteractionResult::Success(crate::interaction::use_on::SwingSource::Client);
            }
            return InteractionResult::Pass;
        }
        let color = super::sheep::dye_of(item).unwrap_or(DEFAULT_COLLAR);
        if color != wolf.collar {
            wolf.collar = color;
            set_wolf_data(cx, &wolf);
            return InteractionResult::Success(crate::interaction::use_on::SwingSource::Client);
        }
        return InteractionResult::Pass;
    }
    // Untamed: a bone tames one in three (the server side only).
    if item.name() != "minecraft:bone" {
        return InteractionResult::Pass;
    }
    if cx.e().next_int(3) == 0 {
        let uuid = cx
            .world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .map(|facts| facts.uuid);
        wolf.tame.set_owner(uuid);
        wolf.tame.tame = true;
        wolf.tame.sitting = true;
        set_wolf_data(cx, &wolf);
        // `applyTamingSideEffects`: the tamed max health and full health.
        cx.mob_mut()
            .living
            .attributes
            .set_base("minecraft:max_health", 40.0);
        cx.mob_mut().living.health = 40.0;
        stop_navigation(cx);
        cx.set_target(None, TargetReason::Unknown);
        cx.entity_event(7);
    } else {
        cx.entity_event(6);
    }
    InteractionResult::Success(crate::interaction::use_on::SwingSource::Server)
}

/// `isFood`: `#minecraft:wolf_food`.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:wolf_food")
}

/// The mob's sound events: the sound variant's adult or baby set.
pub fn sounds(mob: &Mob) -> super::super::sounds::MobSoundSet {
    let Some(wolf) = wolf_data_of(mob) else {
        return super::super::sounds::MobSoundSet::default();
    };
    let names = sound_names(wolf.sound_variant, mob.is_baby());
    super::super::sounds::MobSoundSet {
        ambient: names.ambient,
        hurt: names.hurt,
        death: names.death,
        step: names.step,
    }
}

/// One sound variant's sound events, by `SoundSet` role.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SoundNames {
    ambient: Option<u32>,
    hurt: Option<u32>,
    death: Option<u32>,
    step: Option<u32>,
}

/// The sound event names of a wolf sound variant (`adult_sounds` or `baby_sounds`), parsed
/// once from the generated registry data.
fn sound_names(variant: &str, baby: bool) -> SoundNames {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Vec<(&'static str, SoundNames, SoundNames)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        plank_data::registry::registry_data("minecraft:wolf_sound_variant")
            .unwrap_or_default()
            .iter()
            .map(|(name, json)| {
                let value: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
                let read = |key: &str| {
                    let get = |field: &str| {
                        value
                            .pointer(&format!("/{key}/{field}"))
                            .and_then(serde_json::Value::as_str)
                            .and_then(super::super::sounds::sound_id)
                    };
                    SoundNames {
                        ambient: get("ambient_sound"),
                        hurt: get("hurt_sound"),
                        death: get("death_sound"),
                        step: get("step_sound"),
                    }
                };
                (*name, read("adult_sounds"), read("baby_sounds"))
            })
            .collect()
    });
    cache
        .iter()
        .find(|(name, _, _)| *name == variant)
        .map_or_else(SoundNames::default, |(_, adult, baby_sounds)| {
            if baby { *baby_sounds } else { *adult }
        })
}

/// The wolf fields of the mob in `cx`.
fn wolf_data(cx: &MobCtx<'_>) -> Option<WolfData> {
    match &cx.mob().species {
        Species::Wolf(data) => Some(data.clone()),
        _ => None,
    }
}

/// The wolf fields of `mob`.
fn wolf_data_of(mob: &Mob) -> Option<&WolfData> {
    match &mob.species {
        Species::Wolf(data) => Some(data),
        _ => None,
    }
}

/// Stores the wolf fields of the mob in `cx` and writes its synched values.
fn set_wolf_data(cx: &mut MobCtx<'_>, wolf: &WolfData) {
    let type_id = cx.type_id();
    match &mut cx.mob_mut().species {
        Species::Wolf(data) => *data = wolf.clone(),
        _ => return,
    }
    sync_data(type_id, wolf, &mut cx.base_mut().data);
}

/// `getNavigation().stop()`: on the record's AI, else through the inbox while it is out.
fn stop_navigation(cx: &mut MobCtx<'_>) {
    use crate::entity::ai::Navigator;
    let mob = cx.mob_mut();
    match mob.ai.as_deref_mut() {
        Some(ai) => Navigator::stop(&mut ai.navigation),
        None => mob
            .mob
            .ai_inbox
            .push(crate::entity::mob::state::AiNote::StopNavigation),
    }
}

/// Whether `item` is in the item tag `tag`.
fn item_tagged(item: ItemId, tag: &'static str) -> bool {
    plank_data::tags::static_tag("minecraft:item", tag)
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// The food component's nutrition of `item` (0 without one).
#[allow(
    clippy::cast_precision_loss,
    reason = "a food's nutrition is a small int"
)]
fn nutrition(item: ItemId) -> f32 {
    match plank_items::ItemStack::of(item, 1).get(plank_items::ComponentType::FOOD) {
        Some(plank_items::ComponentValue::Food(food)) => food.nutrition as f32,
        _ => 0.0,
    }
}

/// `Animal.playEatingSound`: the sound variant's eat sound is not modeled; the vanilla
/// generic eat sound plays at the mob with its voice pitch.
fn play_eating_sound(cx: &mut MobCtx<'_>) {
    let Some(sound) = super::super::sounds::sound_id("minecraft:entity.generic.eat") else {
        return;
    };
    let volume = super::super::living::sound_volume(cx.type_id());
    let pitch = super::super::sounds::voice_pitch(cx);
    cx.sound(sound, volume, pitch);
}

/// `Mth.floor` of a position: the block position of an entity.
fn block_pos(pos: Vec3) -> plank_types::BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating, like Java's Mth.floor"
    )]
    plank_types::BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

#[cfg(test)]
mod tests;
