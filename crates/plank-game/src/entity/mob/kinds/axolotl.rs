//! `minecraft:axolotl` (M11d AX): the species data, the variant draws, the brain, the air
//! supply and the bucket.
//!
//! **Record** ([`AxolotlData`]): `Variant` (the int id of the five variants: lucy 0, wild 1,
//! gold 2, cyan 3, blue 4) and `FromBucket`; `playing_dead` is synched only (the play-dead
//! behavior sets it and clears it). The shared `AgeableMob` state keeps `Age`, `AgeLocked`
//! and `InLove`.
//!
//! **Synched values** ([`sync_data`]): `DATA_VARIANT` (int), `DATA_PLAYING_DEAD` and
//! `FROM_BUCKET` (bools); the defaults stay unset.
//!
//! **Spawn** (`Hooks::finalize`): a bucket spawn draws nothing (vanilla returns the group
//! data at once; the bucket's own data is loaded afterwards). Otherwise the group's two
//! common variants are drawn on the first member (two `L.nextInt(4)`), the member's variant
//! is one of them by `L.nextInt(2)`, and from the third member on the group spawns a baby.
//! Then the ageable part (no baby roll: the axolotl group data never spawns babies through
//! the ageable rule) and `Mob`'s part. `check_spawn_rules` is `#minecraft:axolotls_spawnable_on`
//! below the position.
//!
//! **Breeding** (`Hooks::get_breed_offspring`): `E.nextInt(1200) == 0` gives the rare blue
//! variant, else `E.nextBoolean()` picks a parent's variant; the child is persistent.
//!
//! **Air** ([`MAX_AIR`]): the axolotl's maximum air supply is 6000 (five minutes), ten times
//! the shared 300; it can breathe under water, and out of water and rain the air runs out and
//! it dries out ([`handle_air_supply`]).

use plank_items::ItemId;
use plank_items::components::scalar::AxolotlVariant;
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::breeding::BreedOffspring;
use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{AgeableGroup, Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::MobAi;
use crate::entity::ai::brain::Brain;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `Axolotl.AXOLOTL_TOTAL_AIR_SUPPLY`: the maximum air supply (ten times the shared 300).
pub const MAX_AIR: i32 = 6000;
/// `Axolotl.RARE_VARIANT_CHANCE`: one in this many spawns (and breedings) is blue.
pub const RARE_VARIANT_CHANCE: i32 = 1200;
/// `Axolotl.VARIANT_TAG`: the saved key.
pub const VARIANT_TAG: &str = "Variant";
/// `Axolotl.TOTAL_PLAYDEAD_TIME`: how long a hurt axolotl plays dead.
pub const TOTAL_PLAYDEAD_TIME: i32 = 200;

/// The common variants, in enum order (`Variant.getCommonSpawnVariant`).
pub const COMMON_VARIANTS: [AxolotlVariant; 4] = [
    AxolotlVariant::Lucy,
    AxolotlVariant::Wild,
    AxolotlVariant::Gold,
    AxolotlVariant::Cyan,
];

/// The id of `variant` (its declaration index, the synched and saved int).
pub fn variant_id(variant: AxolotlVariant) -> i32 {
    #[allow(clippy::cast_possible_truncation, reason = "five variants")]
    let id = variant as i32;
    id
}

/// `Variant.byId(id)`: the variant with that id, lucy for an unknown one.
pub fn variant_by_id(id: i32) -> AxolotlVariant {
    usize::try_from(id)
        .ok()
        .and_then(AxolotlVariant::from_index)
        .unwrap_or(AxolotlVariant::Lucy)
}

/// `Variant.getCommonSpawnVariant(random)`: one uniform draw of the four common variants.
pub fn common_spawn_variant(random: &mut dyn RandomSource) -> AxolotlVariant {
    let index = random.next_int_bounded(i32::try_from(COMMON_VARIANTS.len()).unwrap_or(4));
    usize::try_from(index)
        .ok()
        .and_then(|index| COMMON_VARIANTS.get(index).copied())
        .unwrap_or(AxolotlVariant::Lucy)
}

/// `Axolotl`'s fields: the variant, the synched play-dead flag and the bucket flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxolotlData {
    /// `DATA_VARIANT`: the variant.
    pub variant: AxolotlVariant,
    /// `DATA_PLAYING_DEAD`: set by the play-dead behavior, never saved.
    pub playing_dead: bool,
    /// `FROM_BUCKET`: spawned by emptying a bucket.
    pub from_bucket: bool,
}

impl Default for AxolotlData {
    fn default() -> Self {
        Self {
            variant: AxolotlVariant::Lucy,
            playing_dead: false,
            from_bucket: false,
        }
    }
}

impl AxolotlData {
    /// `readAdditionalSaveData`: the variant int and `FromBucket`.
    pub fn load(&mut self, nbt: &Compound) {
        self.variant = variant_by_id(nbt.int(VARIANT_TAG).unwrap_or(0));
        self.from_bucket = nbt.boolean("FromBucket").unwrap_or(false);
    }

    /// `addAdditionalSaveData`: the variant int and `FromBucket` (always written).
    pub fn save(&self, out: &mut Compound) {
        out.insert(VARIANT_TAG, variant_id(self.variant));
        out.insert("FromBucket", self.from_bucket);
    }
}

/// `Axolotl`'s hooks: AX overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        ai.brain = Some(Box::new(Brain::new(
            &ai::brain_spec(type_id),
            &mut crate::util::java_random::JavaRandom::new(0),
        )));
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: Vec3,
        _yaw: f32,
    ) {
        finalize(fin, group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        _reason: SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn RandomSource,
    ) -> bool {
        check_spawn_rules(world, pos)
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        brain: Option<&mut Brain>,
    ) {
        ai::custom_server_ai_step(cx, brain);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai::sync_playing_dead(cx);
    }

    fn before_hurt(
        &self,
        world: &mut dyn BlockWorld,
        id: i32,
        source: &crate::living::damage::DamageSource,
        amount: f32,
    ) -> Option<crate::living::damage::HurtOutcome> {
        ai::try_play_dead(world, id, source, amount);
        None
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn interact(
        &self,
        cx: &mut MobCtx<'_>,
        player: i32,
        hand: crate::interaction::place_context::Hand,
    ) -> crate::interaction::use_on::InteractionResult {
        // `Axolotl.mobInteract`: the bucket pickup, else `Animal.mobInteract` (the breeding
        // core in the dispatcher).
        super::super::bucket::mob_bucket_pickup(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn get_breed_offspring(&self, cx: &mut MobCtx<'_>, partner: i32) -> BreedOffspring {
        get_breed_offspring(cx, partner)
    }

    fn remove_when_far_away(
        &self,
        species: &Species,
        named: bool,
        _tick_count: i32,
    ) -> Option<bool> {
        // `Axolotl.removeWhenFarAway`: not from a bucket and not named.
        Some(!from_bucket_of_self(species) && !named)
    }
}

/// The `FromBucket` of an axolotl species, false for another.
fn from_bucket_of_self(species: &Species) -> bool {
    matches!(species, Species::Axolotl(data) if data.from_bucket)
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[VARIANT_TAG, "FromBucket"];

/// Writes an axolotl's synched values into `data`: the variant int, the play-dead flag and
/// the bucket flag; the defaults stay unset.
pub fn sync_data(type_id: i32, axolotl: &AxolotlData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_VARIANT") {
        data.set_typed(type_id, slot, DataValue::Int(variant_id(axolotl.variant)));
    }
    if let Some(slot) = index(type_id, "DATA_PLAYING_DEAD") {
        data.set_typed(type_id, slot, DataValue::Boolean(axolotl.playing_dead));
    }
    if let Some(slot) = index(type_id, "FROM_BUCKET") {
        data.set_typed(type_id, slot, DataValue::Boolean(axolotl.from_bucket));
    }
}

/// `Axolotl.setPlayingDead(dead)`: the species flag and its synched value.
pub fn set_playing_dead(cx: &mut MobCtx<'_>, dead: bool) {
    let type_id = cx.type_id();
    let Some(entity) = cx.world.context().entities.get_mut(cx.id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Species::Axolotl(data) = &mut mob.species else {
        return;
    };
    data.playing_dead = dead;
    sync_data(type_id, data, &mut entity.base.data);
}

/// `Axolotl.isPlayingDead()`.
pub fn is_playing_dead(cx: &MobCtx<'_>) -> bool {
    matches!(&cx.mob().species, Species::Axolotl(data) if data.playing_dead)
}

/// `Axolotl.finalizeSpawn`: see the module documentation.
fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData) {
    if fin.reason == SpawnReason::Bucket {
        return;
    }
    let group_size = group.ageable.as_ref().map_or(0, |ageable| ageable.size);
    let baby = group_size >= 2;
    if group.axolotl.is_none() {
        let first = common_spawn_variant(fin.l());
        let second = common_spawn_variant(fin.l());
        group.axolotl = Some([first, second]);
    }
    let variants = group.axolotl.unwrap_or([AxolotlVariant::Lucy; 2]);
    let pick = fin
        .l()
        .next_int_bounded(i32::try_from(variants.len()).unwrap_or(2));
    let variant = usize::try_from(pick)
        .ok()
        .and_then(|pick| variants.get(pick).copied())
        .unwrap_or(AxolotlVariant::Lucy);
    if let Species::Axolotl(data) = &mut fin.mob.species {
        data.variant = variant;
    }
    if baby && let Some(ageable) = &mut fin.mob.mob.ageable {
        ageable.age = super::super::breeding::BABY_START_AGE;
    }
    // `AxolotlGroupData` is an `AgeableMobGroupData(false)`: the ageable part counts the
    // group and never rolls a baby.
    group.ageable.get_or_insert(AgeableGroup {
        should_spawn_baby: false,
        ..AgeableGroup::default()
    });
    fin.ageable(group);
    fin.mob_part();
}

/// `Axolotl.checkAxolotlSpawnRules`: `#minecraft:axolotls_spawnable_on` below.
pub fn check_spawn_rules(world: &dyn BlockWorld, pos: plank_types::BlockPos) -> bool {
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::blocks::families::state::in_static_tag(
        world.state(below),
        "minecraft:axolotls_spawnable_on",
    )
}

/// `Axolotl.isFood`: `#minecraft:axolotl_food`.
pub fn is_food(item: ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:axolotl_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `Axolotl.handleAirSupply` after the base tick of the stored axolotl `id` whose air was
/// `pre_air` before it, `in_water` being the base tick's `wasTouchingWater`: in water (a
/// bubble column included) or rain the air is full; else the earlier air drops by one, and
/// at −20 it is emptied and hurts 2.0 (`dry_out`). Nothing without AI.
pub fn handle_air_supply(world: &mut dyn BlockWorld, id: i32, pre_air: i32, in_water: bool) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    if mob.mob.no_ai {
        return;
    }
    let alive = entity.base.is_alive() && mob.living.health > 0.0;
    let pos = entity.base.pos;
    let feet = entity.base.block_pos();
    let top = BlockPos::new(
        feet.x,
        crate::entity::physics::collide::floor(pos.y + f64::from(entity.base.height)),
        feet.z,
    );
    let wet = in_water
        || crate::blocks::families::state::name(world.state(feet)) == "minecraft:bubble_column"
        || crate::world::weather::is_raining_at(world.as_dyn(), feet)
        || crate::world::weather::is_raining_at(world.as_dyn(), top);
    let mut dried = false;
    let air = if !alive || wet {
        MAX_AIR
    } else if pre_air - 1 <= -20 {
        dried = true;
        0
    } else {
        pre_air - 1
    };
    if let Some(entity) = world.context().entities.get_mut(id) {
        let base = &mut entity.base;
        if base.air != air {
            base.air = air;
            if let Some(slot) = index(base.type_id, "DATA_AIR_SUPPLY_ID") {
                base.data.set(slot, DataValue::Int(air));
            }
        }
    }
    if dried {
        super::super::living::hurt_stored(
            world,
            id,
            &crate::living::damage::DamageSource::of("minecraft:dry_out"),
            2.0,
        );
    }
}

/// The mob's sound events: the axolotl's ambient (air), hurt and death.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let _ = mob;
    MobSoundSet {
        ambient: sound_id("minecraft:entity.axolotl.idle_air"),
        hurt: sound_id("minecraft:entity.axolotl.hurt"),
        death: sound_id("minecraft:entity.axolotl.death"),
        step: None,
    }
}

/// `Axolotl.getAmbientSound`: the water idle in water, the air one otherwise.
pub fn ambient_override(in_water: bool) -> Option<u32> {
    sound_id(if in_water {
        "minecraft:entity.axolotl.idle_water"
    } else {
        "minecraft:entity.axolotl.idle_air"
    })
}

/// `Axolotl.getBreedOffspring`: the rare blue roll, else a parent's variant by
/// `E.nextBoolean()`; the child is persistent.
pub fn get_breed_offspring(cx: &mut MobCtx<'_>, partner: i32) -> BreedOffspring {
    let own = match &cx.mob().species {
        Species::Axolotl(data) => data.variant,
        _ => return BreedOffspring::Generic,
    };
    let theirs = cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .and_then(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => match &mob.species {
                Species::Axolotl(data) => Some(data.variant),
                _ => None,
            },
            _ => None,
        });
    // `useRareVariant(this.random)`: the entity random, then the rare list's one draw or the
    // parent pick. Drawn before the child's construction so the entity random's sequence is
    // the oracle's.
    let variant = if cx.e().next_int(RARE_VARIANT_CHANCE) == 0 {
        cx.e().next_int(1);
        AxolotlVariant::Blue
    } else if cx.e().next_boolean() {
        own
    } else {
        theirs.unwrap_or(own)
    };
    let type_id = cx.type_id();
    let pos = cx.base().pos;
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    if let crate::entity::EntityKind::Mob(child_mob) = &mut child.kind {
        child_mob.mob.persistence_required = true;
        if let Species::Axolotl(data) = &mut child_mob.species {
            data.variant = variant;
            sync_data(type_id, data, &mut child.base.data);
        }
    }
    BreedOffspring::Child(Box::new(child))
}

#[cfg(test)]
mod tests;

#[path = "axolotl/ai.rs"]
pub(crate) mod ai;
