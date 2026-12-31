//! `minecraft:mooshroom` (M11d DM): the mushroom cow.
//!
//! **Record** ([`MooshroomData`]): `Type` (red or brown) and the optional `stew_effects` a
//! brown mooshroom stores when fed a flower; the lightning bolt that last converted it is a
//! field only. The cow's shared state keeps the age and love fields.
//!
//! **Synched values** ([`sync_data`]): `DATA_TYPE`, the variant's int id (red 0 is the
//! default and stays unset; brown is 1).
//!
//! **Spawn** (`Hooks::check_spawn_rules`): `MushroomCow.checkMushroomSpawnRules`,
//! `#minecraft:mooshrooms_spawnable_on` below and a raw brightness above 8 (a trial spawner
//! skips the light). Its goals are `AbstractCow`'s ([`super::cow::register_goals`]) and its
//! `finalizeSpawn` is the shared ageable and `Mob` part.
//!
//! **Interact** ([`interact`]): a bowl on an adult gives mushroom stew, or the suspicious stew
//! of the stored effects (cleared); shears on an adult shear it into a cow and five mushrooms;
//! a flower on a brown adult stores that flower's effect; anything else is the cow's milking
//! and then the breeding core.
//!
//! **Lightning** ([`thunder_hit`]): a bolt that is not the last one toggles red to brown and
//! brown to red, with the convert sound at volume 2. The base lightning hit is not run
//! (vanilla's override does not call it).
//!
//! **Breeding** ([`get_breed_offspring`]): a mooshroom baby; two parents of the same variant
//! have a one-in-1024 chance of the other variant, else `E.nextBoolean` picks a parent's. A
//! cow and a mooshroom are different classes and cannot mate.
use super::cow::DispenserShear;
use plank_items::ItemId;
use plank_items::components::potion::StewEffect;
use plank_items::registry::{MobEffects, Ref};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::super::breeding::BreedOffspring;
use super::super::convert::{self, ConversionParams};
use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::d1;
use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::ai::MobAi;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::entity::lightning::ThunderOutcome;
use crate::hooks::TransformReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::{Particle, SoundSource, WorldEvent};
use crate::world::game_event::{GameEvent, GameEventContext};

/// `MushroomCow.TAG_STEW_EFFECTS`: the saved effects key.
pub const STEW_EFFECTS_TAG: &str = "stew_effects";
/// `MushroomCow.MUTATE_CHANCE`: one in this many same-variant breedings flips the variant.
pub const MUTATE_CHANCE: i32 = 1024;
/// `SuspiciousStewEffects.DEFAULT_DURATION`: the duration a missing key reads as.
pub const DEFAULT_STEW_DURATION: i32 = 160;

/// `MushroomCow.Variant`: the two mushroom colours.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MooshroomVariant {
    /// `red` (the default).
    #[default]
    Red,
    /// `brown`.
    Brown,
}

impl MooshroomVariant {
    /// The serialised name (`Type` and the registry key's path).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Brown => "brown",
        }
    }

    /// `id`: the synched int (also the `minecraft:mooshroom/variant` registry id).
    pub const fn id(self) -> i32 {
        match self {
            Self::Red => 0,
            Self::Brown => 1,
        }
    }

    /// `byId`: the variant of an int, red out of range (`ByIdMap` clamps).
    pub fn by_id(id: i32) -> Self {
        if id >= 1 { Self::Brown } else { Self::Red }
    }

    /// The variant named `name` (`red`/`brown`), `None` for anything else.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "red" => Some(Self::Red),
            "brown" => Some(Self::Brown),
            _ => None,
        }
    }

    /// The other variant (the lightning toggle, the mutation).
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::Red => Self::Brown,
            Self::Brown => Self::Red,
        }
    }
}

/// `MushroomCow`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MooshroomData {
    /// `Type`: the variant.
    pub variant: MooshroomVariant,
    /// `stewEffects`: the effects a bowl takes next, if any.
    pub stew_effects: Option<Vec<StewEffect>>,
    /// `lastLightningBoltUUID`: the bolt that last toggled the variant (not saved).
    pub last_lightning_bolt: Option<u128>,
}

impl MooshroomData {
    /// `readAdditionalSaveData`: `Type` (an unreadable value is the default red) and
    /// `stew_effects`.
    pub fn load(&mut self, nbt: &Compound) {
        self.variant = nbt
            .string("Type")
            .and_then(MooshroomVariant::from_name)
            .unwrap_or_default();
        self.stew_effects = nbt.list(STEW_EFFECTS_TAG).map(read_stew_effects);
    }

    /// `addAdditionalSaveData`: `Type` always and `stew_effects` when there are effects.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Type", Tag::String(self.variant.name().to_owned()));
        if let Some(effects) = &self.stew_effects {
            out.insert(STEW_EFFECTS_TAG, Tag::List(write_stew_effects(effects)));
        }
    }
}

/// Reads one `SuspiciousStewEffects.Entry` list: `id` required, `duration` default 160.
fn read_stew_effects(entries: &[Tag]) -> Vec<StewEffect> {
    entries
        .iter()
        .filter_map(|entry| {
            let entry = entry.as_compound()?;
            let effect = Ref::<MobEffects>::from_name(entry.string("id")?)?;
            Some(StewEffect {
                effect,
                duration: entry.int("duration").unwrap_or(DEFAULT_STEW_DURATION),
            })
        })
        .collect()
}

/// Writes the entries: `id` always, `duration` unless it is the default.
fn write_stew_effects(effects: &[StewEffect]) -> Vec<Tag> {
    effects
        .iter()
        .map(|effect| {
            let mut entry = Compound::new();
            entry.insert("id", Tag::String(effect.effect.name().to_owned()));
            if effect.duration != DEFAULT_STEW_DURATION {
                entry.insert("duration", Tag::Int(effect.duration));
            }
            Tag::Compound(entry)
        })
        .collect()
}

/// `Mooshroom`'s hooks: DM overrides only the hooks it implements.
pub struct Hooks;

impl d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        super::cow::register_goals(ai, type_id);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        _l: &mut dyn RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, type_id: i32) -> MobSoundSet {
        // `MushroomCow` inherits `AbstractCow`'s sound set (the cow's).
        super::cow::sounds(mob, type_id)
    }

    fn thunder_hit(&self, cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
        thunder_hit(cx, bolt)
    }

    fn get_breed_offspring(&self, cx: &mut MobCtx<'_>, partner: i32) -> BreedOffspring {
        get_breed_offspring(cx, partner)
    }

    fn is_food(&self, item: ItemId) -> bool {
        super::cow::is_food(item)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::cow::experience_reward(cx)
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Type", STEW_EFFECTS_TAG];

/// Writes a mooshroom's synched variant into `data`: the default red stays unset.
pub fn sync_data(type_id: i32, mooshroom: &MooshroomData, data: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_TYPE") else {
        return;
    };
    if mooshroom.variant == MooshroomVariant::Red {
        data.reset(slot);
    } else {
        data.set_typed(type_id, slot, DataValue::Int(mooshroom.variant.id()));
    }
}

/// The mooshroom fields of a species, if it is one.
fn mooshroom(species: &Species) -> Option<&MooshroomData> {
    match species {
        Species::Mooshroom(data) => Some(data),
        _ => None,
    }
}

/// The mooshroom fields of a species, mutable.
fn mooshroom_mut(species: &mut Species) -> Option<&mut MooshroomData> {
    match species {
        Species::Mooshroom(data) => Some(data),
        _ => None,
    }
}

/// `Mooshroom`'s part of `mobInteract` (see the module documentation); `Pass` hands over to
/// the breeding core.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    let baby = cx.mob().is_baby();
    let name = item.name();
    let variant = mooshroom(&cx.mob().species).map(|data| data.variant);

    // `itemStack.is(Items.BOWL) && !isBaby()`: stew, suspicious when effects are stored.
    if name == "minecraft:bowl" && !baby {
        // The stew is read before the stored effects are cleared.
        if let Some(stew) = cx.entity().and_then(stew_stack) {
            cx.fill_held(stew, false);
        }
        let suspicious = mooshroom(&cx.mob().species).and_then(|data| data.stew_effects.clone());
        if let Some(data) = mooshroom_mut(&mut cx.mob_mut().species) {
            data.stew_effects = None;
        }
        let sound = if suspicious.is_some() {
            "minecraft:entity.mooshroom.suspicious_milk"
        } else {
            "minecraft:entity.mooshroom.milk"
        };
        play_at_self(cx, sound, 1.0);
        return InteractionResult::Success(crate::interaction::use_on::SwingSource::Client);
    }

    // `itemStack.is(Items.SHEARS) && readyForShearing()`.
    if name == "minecraft:shears" && !baby {
        // The event comes after the shear, from where the mooshroom stood; it is a cow by
        // then, so the position and the player's facts are read first.
        let position = cx.base().pos;
        let mut context = GameEventContext::of(EntityRef::Player(player));
        if let Some(facts) = cx.world.players().iter().find(|p| p.entity_id == player) {
            context.source_flags.spectator = facts.spectator;
            context.source_flags.stepping_carefully = facts.sneaking;
        }
        // Paper rolls the table (`generateDefaultDrops`), then asks the hook.
        let drops = shearing_drops(cx);
        if !super::cow::may_shear(cx, player, hand) {
            return InteractionResult::Pass;
        }
        shear_with(cx, SoundSource::Players, &drops);
        cx.wear_held(1);
        cx.world
            .post_game_event(GameEvent::SHEAR, position, &context);
        return InteractionResult::Success(crate::interaction::use_on::SwingSource::Client);
    }

    // A brown adult with a flower stores its effect (using the item); with effects
    // already stored it only puffs smoke and the item is kept.
    if variant == Some(MooshroomVariant::Brown)
        && !baby
        && let Some(effect) = flower_effect(item)
    {
        let stored = mooshroom(&cx.mob().species).is_some_and(|data| data.stew_effects.is_some());
        if stored {
            // The smoke particles are not sent; their draws are a documented gap.
            return InteractionResult::Success(crate::interaction::use_on::SwingSource::Client);
        }
        if let Some(data) = mooshroom_mut(&mut cx.mob_mut().species) {
            data.stew_effects = Some(vec![effect]);
        }
        cx.consume_held();
        play_at_self(cx, "minecraft:entity.mooshroom.eat", 2.0);
        // The effect particles are not sent; their draws are a documented gap.
        return InteractionResult::Success(crate::interaction::use_on::SwingSource::Client);
    }

    super::cow::interact(cx, player, hand)
}

/// The stew a bowl takes from `entity` (`MushroomCow.mobInteract`'s filled
/// result): a suspicious stew carrying the stored effects, or a plain mushroom
/// stew. `None` for anything but an adult mooshroom. The caller captures it before
/// the interaction, which clears the stored effects.
pub fn stew_stack(entity: &crate::entity::Entity) -> Option<plank_items::ItemStack> {
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    if mob.is_baby() {
        return None;
    }
    let data = mooshroom(&mob.species)?;
    match &data.stew_effects {
        Some(effects) => {
            let mut stack =
                plank_items::ItemStack::of(ItemId::from_name("minecraft:suspicious_stew")?, 1);
            stack.set(
                plank_items::ComponentType::SUSPICIOUS_STEW_EFFECTS,
                plank_items::ComponentValue::StewEffects(std::sync::Arc::new(effects.clone())),
            );
            Some(stack)
        }
        None => {
            ItemId::from_name("minecraft:mushroom_stew").map(|id| plank_items::ItemStack::of(id, 1))
        }
    }
}

/// `Entity.playSound` at the mob: its position and the neutral source, heard by everyone;
/// nothing for a silent mob.
fn play_at_self(cx: &mut MobCtx<'_>, sound: &str, volume: f32) {
    if !cx.base().silent
        && let Some(sound) = sound_id(sound)
    {
        let base = cx.base().pos;
        cx.world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Neutral,
            pos: base,
            volume,
            pitch: 1.0,
            except: None,
        });
    }
}

/// `readyForShearing`: not a baby.
pub fn ready_for_shearing(cx: &MobCtx<'_>) -> bool {
    !cx.mob().is_baby()
}

/// `Shearable.shear(level, SoundSource.BLOCKS, tool)` for a dispenser: an adult
/// mooshroom shears into a cow. Whether it was ready.
pub fn shear_for_dispenser(cx: &mut MobCtx<'_>, by: DispenserShear) -> bool {
    if !ready_for_shearing(cx) {
        return false;
    }
    let drops = shearing_drops(cx);
    if !super::cow::may_dispense_shear(cx, by) {
        return false;
    }
    shear_with(cx, SoundSource::Blocks, &drops);
    true
}

/// `shear(level, source, tool)`: the conversion into a cow whose callback drops the variant's
/// mushrooms, then the shear sound on the cow and the explosion particle (the sound is queued
/// after the conversion because the mooshroom is gone by the drain).
pub fn shear(cx: &mut MobCtx<'_>, source: SoundSource) {
    // Paper rolls the table before the conversion (`generateDefaultDrops`).
    let drops = shearing_drops(cx);
    shear_with(cx, source, &drops);
}

fn shearing_drops(cx: &mut MobCtx<'_>) -> Vec<plank_items::ItemStack> {
    crate::loot::interact::roll_shearing(cx.world, "minecraft:shearing/mooshroom", cx.id)
}

fn shear_with(cx: &mut MobCtx<'_>, source: SoundSource, drops: &[plank_items::ItemStack]) {
    let Some(cow_type) = crate::entity::types::type_id("minecraft:cow") else {
        return;
    };
    // The drops appear at `getY(1.0)`, the mooshroom's height.
    let height = f64::from(cx.base().height);
    let pos = cx.base().pos;
    let cow = convert::convert_to_with(
        cx,
        cow_type,
        TransformReason::Unknown,
        ConversionParams::single(false, false),
        |cx, _cow| {
            for stack in drops {
                let spawned = super::sheep::spawn_with_offset(cx, stack.clone(), height);
                // A plain new item entity: no pickup delay.
                if let Some(entity) = spawned.and_then(|id| cx.world.context().entities.get_mut(id))
                    && let EntityKind::Item(item) = &mut entity.kind
                {
                    item.pickup_delay = 0;
                }
            }
        },
    );
    let entity = cow.unwrap_or(cx.id);
    if let Some(sound) = sound_id("minecraft:entity.mooshroom.shear") {
        cx.world
            .context()
            .events
            .entities
            .push(EntityEvent::SoundEntity {
                sound,
                source,
                entity,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
    // `sendParticles(ParticleTypes.EXPLOSION, x, y(0.5), z, 1, 0, 0, 0, 0)`.
    let particle = Particle::Simple(
        plank_data::registry::static_registry("minecraft:particle_type")
            .and_then(|registry| registry.id_of("minecraft:explosion"))
            .unwrap_or(0),
    );
    cx.world.context().events.push(WorldEvent::Particles {
        particle,
        override_limiter: false,
        always_show: false,
        pos: [pos.x, pos.y + height * 0.5, pos.z],
        dist: [0.0; 3],
        max_speed: [0.0; 3],
        count: 1,
    });
}

/// The `SuspiciousStewEffects` of a flower item (`SuspiciousEffectHolder.tryGet`: the flower
/// blocks, the wither rose and both eyeblossoms), if it is one. The effect and seconds are the
/// vanilla block registrations, the same as the official suspicious stew recipes.
pub fn flower_effect(item: ItemId) -> Option<StewEffect> {
    let (effect, seconds): (&str, f32) = match item.name() {
        "minecraft:dandelion" | "minecraft:golden_dandelion" | "minecraft:blue_orchid" => {
            ("minecraft:saturation", 0.35)
        }
        "minecraft:torchflower" | "minecraft:poppy" => ("minecraft:night_vision", 5.0),
        "minecraft:allium" => ("minecraft:fire_resistance", 3.0),
        "minecraft:azure_bluet" | "minecraft:open_eyeblossom" => ("minecraft:blindness", 11.0),
        "minecraft:closed_eyeblossom" => ("minecraft:nausea", 7.0),
        "minecraft:wither_rose" => ("minecraft:wither", 7.0),
        "minecraft:red_tulip"
        | "minecraft:orange_tulip"
        | "minecraft:white_tulip"
        | "minecraft:pink_tulip" => ("minecraft:weakness", 7.0),
        "minecraft:oxeye_daisy" => ("minecraft:regeneration", 7.0),
        "minecraft:cornflower" => ("minecraft:jump_boost", 5.0),
        "minecraft:lily_of_the_valley" => ("minecraft:poison", 11.0),
        _ => return None,
    };
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
    let duration = (seconds * 20.0) as i32;
    Some(StewEffect {
        effect: Ref::from_name(effect)?,
        duration,
    })
}

/// `Mooshroom.checkMushroomSpawnRules`: `#minecraft:mooshrooms_spawnable_on` below and bright
/// enough (a trial spawner skips the light).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let bright = matches!(reason, crate::hooks::SpawnReason::TrialSpawner)
        || crate::world::light::raw_brightness(world, pos, 0) > 8;
    crate::blocks::families::state::in_static_tag(
        world.state(below),
        "minecraft:mooshrooms_spawnable_on",
    ) && bright
}

/// `PathfinderMob.checkSpawnRules` for the mooshroom: `MushroomCow.getWalkTargetValue` at
/// the position is at least 0 (mycelium below is 10, else the light cost).
pub fn check_mob_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    if plank_data::blocks::block_of_state(world.state(below))
        .is_some_and(|block| block.name == "minecraft:mycelium")
    {
        return true;
    }
    crate::entity::ai::random_pos::light_cost(world, pos) >= 0.0
}

/// `MushroomCow.thunderHit`: the bolt UUID deduplicated, the variant toggled and the convert
/// sound at volume 2. The base hit is not run (the override does not call it).
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let Some(bolt_uuid) = cx
        .world
        .context_ref()
        .entities
        .get(bolt)
        .map(|entity| entity.base.uuid)
    else {
        return ThunderOutcome::Handled;
    };
    let last = mooshroom(&cx.mob().species).and_then(|data| data.last_lightning_bolt);
    if last == Some(bolt_uuid) {
        return ThunderOutcome::Handled;
    }
    let type_id = cx.type_id();
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id)
        && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = mooshroom_mut(&mut mob.species)
    {
        data.variant = data.variant.other();
        data.last_lightning_bolt = Some(bolt_uuid);
        sync_data(type_id, data, &mut entity.base.data);
    }
    play_at_self(cx, "minecraft:entity.mooshroom.convert", 2.0);
    ThunderOutcome::Handled
}

/// `MushroomCow.getBreedOffspring`: a mooshroom baby of the mutation or a parent's variant.
pub fn get_breed_offspring(cx: &mut MobCtx<'_>, partner: i32) -> BreedOffspring {
    let own = match &cx.mob().species {
        Species::Mooshroom(data) => data.variant,
        _ => return BreedOffspring::Generic,
    };
    let mate = cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .and_then(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => mooshroom(&mob.species).map(|data| data.variant),
            _ => None,
        });
    let type_id = cx.type_id();
    let pos = cx.base().pos;
    // Drawn before the child's construction so the entity random's sequence is the oracle's
    // (the child's own constructor random is not the mother's in vanilla).
    let variant = offspring_variant(own, mate.unwrap_or(own), cx.e());
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    if let crate::entity::EntityKind::Mob(mob) = &mut child.kind
        && let Some(data) = mooshroom_mut(&mut mob.species)
    {
        data.variant = variant;
        sync_data(type_id, data, &mut child.base.data);
    }
    BreedOffspring::Child(Box::new(child))
}

/// `MushroomCow.getOffspringVariant`: two equal variants draw `nextInt(1024)` first (a 0
/// flips to the other), else `nextBoolean` picks the mother's or the mate's.
pub fn offspring_variant(
    own: MooshroomVariant,
    mate: MooshroomVariant,
    e: &mut crate::util::java_random::JavaRandom,
) -> MooshroomVariant {
    if own == mate && e.next_int(MUTATE_CHANCE) == 0 {
        own.other()
    } else if e.next_boolean() {
        own
    } else {
        mate
    }
}

#[cfg(test)]
#[path = "mooshroom/tests.rs"]
mod tests;
