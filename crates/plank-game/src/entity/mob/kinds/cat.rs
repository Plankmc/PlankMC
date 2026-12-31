//! `minecraft:cat` (M11d CT): the species data and behaviour of the cat.
//!
//! **Record.** [`CatData`] holds the tamable base ([`TameData`]: `Owner`, `Sitting`, the tame
//! flag), the synched in-sitting-pose flag, the `cat_variant` and `cat_sound_variant` names,
//! the collar colour (legacy dye id) and the `lying` / `relax_state_one` synched flags. The
//! variant keys are strings of their registry, an unknown one keeping the current value; the
//! collar is a byte.
//!
//! **Synched data.** `DATA_FLAGS_ID` bit 1 is the sitting pose and bit 4 tame;
//! `DATA_OWNERUUID_ID` is the owner UUID (an optional living entity reference);
//! `DATA_VARIANT_ID` and `DATA_SOUND_VARIANT_ID` are registry ids; `DATA_COLLAR_COLOR` an int;
//! `IS_LYING` and `RELAX_STATE_ONE` booleans. A value equal to the definition is not sent
//! (`SynchedData::set_typed`), as vanilla sends only changed values.
//!
//! **Behaviour.** Taming with cat food (one in three), collar dyeing, healing, sitting, the
//! feline goals (`super::super::ai::goal::feline`) including the relax-on-owner goal and
//! its morning gift, the poses from the move speed, and the phantom scare (the creeper scare
//! is the creeper's own avoid goals). Known differences: the ambient purreow draw (the sound
//! hook has no random) and the gift item's position (dropped at the cat, not in front of its
//! body).

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::tame::TameData;
use super::super::{Mob, MobCtx};
use super::cow::item_tagged;
use super::sheep;
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::BlockWorld;

/// The default cat variant (`CatVariants.BLACK`).
pub const DEFAULT_VARIANT: &str = "minecraft:black";
/// The default cat sound variant (`CatSoundVariants.CLASSIC`).
pub const DEFAULT_SOUND_VARIANT: &str = "minecraft:classic";
/// The default collar colour (`DyeColor.RED`'s legacy id).
pub const DEFAULT_COLLAR_COLOR: u8 = 14;
/// The cat variant registry.
pub const VARIANT_REGISTRY: &str = "minecraft:cat_variant";
/// The cat sound variant registry.
pub const SOUND_VARIANT_REGISTRY: &str = "minecraft:cat_sound_variant";
/// `TamableAnimal.TELEPORT_WHEN_DISTANCE_IS_SQ` (also in [`super::super::tame`]).
pub const TELEPORT_WHEN_DISTANCE_IS_SQ: f64 = 144.0;

/// `Cat`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct CatData {
    /// `TamableAnimal`'s owner, tame and ordered-to-sit state.
    pub tame: TameData,
    /// `isInSittingPose` (synched flag bit 1).
    pub in_sitting_pose: bool,
    /// `DATA_VARIANT_ID`: a `cat_variant` name.
    pub variant: &'static str,
    /// `DATA_SOUND_VARIANT_ID`: a `cat_sound_variant` name.
    pub sound_variant: &'static str,
    /// `DATA_COLLAR_COLOR`: the legacy dye id.
    pub collar_color: u8,
    /// `IS_LYING`.
    pub lying: bool,
    /// `RELAX_STATE_ONE`.
    pub relax_state_one: bool,
}

impl Default for CatData {
    fn default() -> Self {
        Self {
            tame: TameData::default(),
            in_sitting_pose: false,
            variant: DEFAULT_VARIANT,
            sound_variant: DEFAULT_SOUND_VARIANT,
            collar_color: DEFAULT_COLLAR_COLOR,
            lying: false,
            relax_state_one: false,
        }
    }
}

impl CatData {
    /// `readAdditionalSaveData`: the tamable base, then the variant, sound variant and
    /// collar; the sitting pose follows the ordered flag.
    pub fn load(&mut self, nbt: &Compound) {
        self.tame.load(nbt);
        self.in_sitting_pose = self.tame.sitting;
        read_variant(nbt, "variant", VARIANT_REGISTRY, &mut self.variant);
        read_variant(
            nbt,
            "sound_variant",
            SOUND_VARIANT_REGISTRY,
            &mut self.sound_variant,
        );
        // A missing or malformed tag reads the default; a numeric id out of range reads
        // white (`byId`'s zero strategy).
        self.collar_color = nbt.get("CollarColor").map_or(DEFAULT_COLLAR_COLOR, |tag| {
            dye_id(tag).unwrap_or(DEFAULT_COLLAR_COLOR)
        });
    }

    /// `addAdditionalSaveData` in the source order: the tamable base, the variant, the sound
    /// variant, the collar.
    pub fn save(&self, out: &mut Compound) {
        self.tame.save(out);
        out.insert("variant", self.variant);
        out.insert("sound_variant", self.sound_variant);
        out.insert("CollarColor", Tag::Byte(collar_byte(self.collar_color)));
    }
}

/// A dye id as the saved byte (`DyeColor.LEGACY_ID_CODEC`).
fn collar_byte(id: u8) -> i8 {
    id.cast_signed()
}

/// The dye id of a saved `CollarColor` tag: the numeric tags narrowed to a byte, an id of
/// 0..=15 kept (out of range reads as white, `byId`'s zero strategy).
fn dye_id(tag: &Tag) -> Option<u8> {
    #[allow(clippy::cast_possible_truncation, reason = "the codec reads a byte")]
    let byte = match tag {
        Tag::Byte(v) => *v,
        Tag::Short(v) => *v as i8,
        Tag::Int(v) => *v as i8,
        Tag::Long(v) => *v as i8,
        _ => return None,
    };
    Some(u8::try_from(byte).ok().filter(|id| *id < 16).unwrap_or(0))
}

/// Reads a variant key against the entries of `registry`: a known name replaces `current`.
fn read_variant(nbt: &Compound, key: &str, registry: &str, current: &mut &'static str) {
    let Some(name) = nbt.string(key) else {
        return;
    };
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    if let Some(found) = plank_data::registry::synced_registry(registry).and_then(|registry| {
        registry
            .entries
            .iter()
            .find(|entry| **entry == name.as_str())
    }) {
        *current = *found;
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "Owner",
    "Sitting",
    "variant",
    "sound_variant",
    "CollarColor",
];

/// The cat fields of `species`, if it is a cat.
pub const fn data(species: &Species) -> Option<&CatData> {
    match species {
        Species::Cat(data) => Some(data),
        _ => None,
    }
}

/// The cat fields of `species`, mutably.
pub const fn data_mut(species: &mut Species) -> Option<&mut CatData> {
    match species {
        Species::Cat(data) => Some(data),
        _ => None,
    }
}

/// Whether `species` is a cat.
pub const fn is_cat(species: &Species) -> bool {
    matches!(species, Species::Cat(_))
}

/// `mobInteract`'s species part (see the module documentation); `Pass` hands over to the
/// breeding core.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    let Some(facts) = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .copied()
    else {
        return InteractionResult::Pass;
    };
    let player_uuid = facts.uuid;
    let (tame, owned, collar) = match data(&cx.mob().species) {
        Some(data) => (
            data.tame.tame,
            data.tame.is_owned_by(player_uuid),
            data.collar_color,
        ),
        None => return InteractionResult::Pass,
    };
    if tame && owned {
        if item_tagged(item, "minecraft:cat_collar_dyes") {
            if let Some(color) = sheep::dye_of(item)
                && color != collar
            {
                // 26.4 adds `level.playSound(null, this, DYE_USE, PLAYERS)`: everyone hears
                // it. 26.3 recolours silently.
                if plank_data::game_data::current() == plank_data::GameVersion::V26_4
                    && let Some(sound) = sound_id("minecraft:item.dye.use")
                {
                    let pos = cx.base().pos;
                    cx.world.context().events.entities.push(
                        crate::entity::events::EntityEvent::Sound {
                            sound,
                            source: crate::world::events::SoundSource::Players,
                            pos,
                            volume: 1.0,
                            pitch: 1.0,
                            except: None,
                        },
                    );
                }
                cx.consume_held();
                update(cx, |data| data.collar_color = color);
                cx.mob_mut().mob.persistence_required = true;
                return InteractionResult::Success(SwingSource::Client);
            }
        } else if is_food(item) && cx.mob().living.health < cx.mob().living.max_health() {
            cx.use_player_item();
            heal_with_food(cx, item);
            return InteractionResult::Success(SwingSource::Client);
        }
        // `super.mobInteract` (the breeding core), then the sit toggle when it consumed
        // nothing. The core is called here once, so it never runs again for this answer.
        let parent = crate::entity::mob::breeding::interact(cx, player, hand);
        if parent == InteractionResult::Pass {
            let sitting = data(&cx.mob().species).is_some_and(|data| data.tame.sitting);
            // Only the order changes; the sit goal changes the shown pose.
            update(cx, |data| data.tame.sitting = !sitting);
            // The toggle uses no item up.
            return InteractionResult::Success(SwingSource::Client);
        }
        return parent;
    }
    if !tame && is_food(item) {
        // `usePlayerItem`, `tryToTame`, `setPersistenceRequired`, the eat sound, all on the
        // server.
        cx.use_player_item();
        let success = cx.e().next_int(3) == 0;
        if success {
            update(cx, |data| {
                data.tame.owner = Some(player_uuid);
                data.tame.tame = true;
                data.tame.sitting = true;
            });
        }
        cx.mob_mut().mob.persistence_required = true;
        if success {
            let fact = super::super::tame::fact_of_cx(cx);
            cx.world.context().award.tamed_animal(player, &fact);
        }
        cx.entity_event(if success { 7 } else { 6 });
        play_sound(cx, "eat");
        return InteractionResult::Success(SwingSource::Server);
    }
    // The core's `super.mobInteract` runs once in the caller.
    InteractionResult::Pass
}

/// `heal(healingFactor * food.nutrition)` of a cat fed `item` (the default 1.0 without a food
/// component).
fn heal_with_food(cx: &mut MobCtx<'_>, item: ItemId) {
    let stack = plank_items::ItemStack::of(item, 1);
    let amount = crate::interaction::consume::food(&stack).map_or(1.0, |food| {
        #[allow(clippy::cast_precision_loss, reason = "a nutrition of a few points")]
        {
            food.nutrition as f32
        }
    });
    let mob = cx.mob_mut();
    let max = mob.living.max_health();
    mob.living.health = (mob.living.health + amount).min(max);
    let health = mob.living.health;
    if let Some(slot) = index(cx.type_id(), "DATA_HEALTH_ID") {
        cx.base_mut().data.set(slot, DataValue::Float(health));
    }
    play_sound(cx, "eat");
}

/// `setInSittingPose(value)`: the pose flag and its synched bit.
pub fn set_in_sitting_pose(cx: &mut MobCtx<'_>, value: bool) {
    update(cx, |data| data.in_sitting_pose = value);
}

/// `setLying(value)`: the lying flag and its synched bit.
pub fn set_lying(cx: &mut MobCtx<'_>, value: bool) {
    update(cx, |data| data.lying = value);
}

/// `setRelaxStateOne(value)`: the relaxed flag and its synched bit.
pub fn set_relax_state_one(cx: &mut MobCtx<'_>, value: bool) {
    update(cx, |data| data.relax_state_one = value);
}

/// `gameplay/cat_waking_up_gift_chance` at the timeline's night value (the environment
/// attribute system is not modelled yet; the default is 0 and the night track holds 0.7).
pub const CAT_WAKING_UP_GIFT_CHANCE: f32 = 0.7;

/// `CatRelaxOnOwnerGoal.giveMorningGift`: the cat randomly teleports around its block
/// position, or its leash holder's when leashed (three `E` draws), then the
/// `cat_morning_gift` loot drops in front of its body.
pub fn give_morning_gift(cx: &mut MobCtx<'_>) {
    let holder_block = cx
        .mob()
        .mob
        .leash
        .as_ref()
        .filter(|_| crate::entity::mob::leash::is_leashed(cx.mob()))
        .and_then(crate::entity::leash::LeashData::holder)
        .and_then(|holder| crate::entity::mob::leash::resolve_holder(cx.world.as_dyn(), holder))
        .map(|view| view.block);
    let base = holder_block.unwrap_or_else(|| cx.base().block_pos());
    let x = f64::from(base.x + cx.e().next_int(11) - 5);
    let y = f64::from(base.y + cx.e().next_int(5) - 2);
    let z = f64::from(base.z + cx.e().next_int(11) - 5);
    random_teleport(cx, x, y, z);
    // The loot first (its table draws), then each stack at the vanilla spot in front of the
    // cat: x − sin(yBodyRot), y, z + cos(yBodyRot), with the body yaw in degrees.
    let stacks = super::chicken::gift_stacks(cx, "minecraft:gameplay/cat_morning_gift");
    let pos = cx.base().block_pos();
    let rot = cx.mob().mob.body.body_yaw;
    let rad = rot * DEG_TO_RAD;
    let x = f64::from(pos.x) - f64::from(crate::util::mth::sin(rad));
    let y = f64::from(pos.y);
    let z = f64::from(pos.z) + f64::from(crate::util::mth::cos(rad));
    for stack in stacks {
        super::chicken::spawn_at(cx, stack, plank_types::Vec3::new(x, y, z));
    }
}

/// `(float) (Math.PI / 180.0)`.
#[allow(clippy::cast_possible_truncation, reason = "vanilla's float constant")]
const DEG_TO_RAD: f32 = (std::f64::consts::PI / 180.0) as f32;

/// `Entity.randomTeleport(x, y, z, false, #cat_does_not_teleport_to)`: down to the first
/// `#entities_can_teleport_to` floor, then the position checks; the cat snaps there and its
/// navigation stops. False when no position is valid.
pub fn random_teleport(cx: &mut MobCtx<'_>, x: f64, y: f64, z: f64) -> bool {
    use crate::blocks::families::state;

    let clamped = cx.world.world_border().clamp_vec3_to_bound(x, y, z);
    let (x, z) = (clamped.x, clamped.z);
    let mut y = y;
    let mut pos = crate::entity::ai::goal::target::block_of(plank_types::Vec3::new(x, y, z));
    if !cx.world.is_loaded(pos) {
        return false;
    }
    while pos.y > cx.world.min_y() {
        pos = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
        let floor = cx.world.state(pos);
        if state::in_static_tag(floor, "minecraft:entities_can_teleport_to") {
            return check_position_and_teleport(cx, x, y, z, floor);
        }
        y -= 1.0;
    }
    false
}

/// `checkPositionAndTeleport`: the floor and every block of the box must not be avoided, the
/// box free of collisions and liquid, the block under the feet not water; then the teleport.
fn check_position_and_teleport(cx: &mut MobCtx<'_>, x: f64, y: f64, z: f64, floor: u16) -> bool {
    use crate::blocks::families::state;

    let avoided = |block: u16| state::in_static_tag(block, "minecraft:cat_does_not_teleport_to");
    if avoided(floor) {
        return false;
    }
    let (width, height) = (cx.base().width, cx.base().height);
    let half = f64::from(width) / 2.0;
    let aabb = [
        x - half,
        y,
        z - half,
        x + half,
        y + f64::from(height),
        z + half,
    ];
    if !crate::entity::physics::collide::no_collision(
        cx.world.as_dyn(),
        &aabb,
        &crate::entity::physics::shapes::CollisionContext::empty(),
    ) {
        return false;
    }
    let min = crate::entity::ai::goal::target::block_of(plank_types::Vec3::new(
        aabb[0], aabb[1], aabb[2],
    ));
    let max = crate::entity::ai::goal::target::block_of(plank_types::Vec3::new(
        aabb[3], aabb[4], aabb[5],
    ));
    for bx in min.x..=max.x {
        for by in min.y..=max.y {
            for bz in min.z..=max.z {
                let block = cx.world.state(plank_types::BlockPos::new(bx, by, bz));
                if !crate::fluids::state::fluid_state(block).is_empty() || avoided(block) {
                    return false;
                }
            }
        }
    }
    // `canRandomlyTeleportTo`: no water under the feet.
    let below = crate::entity::ai::goal::target::block_of(plank_types::Vec3::new(x, y, z));
    let below = plank_types::BlockPos::new(below.x, below.y - 1, below.z);
    if crate::fluids::state::fluid_state(cx.world.state(below)).is_water() {
        return false;
    }
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id) {
        entity.base.pos = plank_types::Vec3::new(x, y, z);
        entity.base.sync_position = true;
        entity.base.forget_known_position();
    }
    cx.world.context().entities.moved(cx.id);
    true
}

/// Changes the cat fields of the mob in `cx` and writes their synched values.
fn update(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut CatData)) {
    let type_id = cx.type_id();
    let data = match &mut cx.mob_mut().species {
        Species::Cat(data) => {
            f(data);
            data.clone()
        }
        _ => return,
    };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}

/// Writes the cat's synched values into `synched`.
pub fn sync_data(type_id: i32, data: &CatData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_FLAGS_ID") {
        let flags = u8::from(data.in_sitting_pose) | (u8::from(data.tame.tame) << 2);
        synched.set_typed(type_id, slot, DataValue::Byte(flags));
    }
    if let Some(slot) = index(type_id, "DATA_OWNERUUID_ID") {
        match data.tame.owner {
            Some(uuid) => synched.set(slot, DataValue::Encoded(owner_bytes(uuid))),
            None => synched.reset(slot),
        }
    }
    sync_holder(
        type_id,
        "DATA_VARIANT_ID",
        data.variant,
        VARIANT_REGISTRY,
        DEFAULT_VARIANT,
        synched,
    );
    sync_holder(
        type_id,
        "DATA_SOUND_VARIANT_ID",
        data.sound_variant,
        SOUND_VARIANT_REGISTRY,
        DEFAULT_SOUND_VARIANT,
        synched,
    );
    if let Some(slot) = index(type_id, "DATA_COLLAR_COLOR") {
        synched.set_typed(type_id, slot, DataValue::Int(i32::from(data.collar_color)));
    }
    if let Some(slot) = index(type_id, "IS_LYING") {
        synched.set_typed(type_id, slot, DataValue::Boolean(data.lying));
    }
    if let Some(slot) = index(type_id, "RELAX_STATE_ONE") {
        synched.set_typed(type_id, slot, DataValue::Boolean(data.relax_state_one));
    }
}

/// A registry-backed synched value: its registry id as a `VarInt`, or the default unsent.
fn sync_holder(
    type_id: i32,
    slot_name: &str,
    value: &str,
    registry: &str,
    default: &str,
    synched: &mut SynchedData,
) {
    let Some(slot) = index(type_id, slot_name) else {
        return;
    };
    if value == default {
        synched.reset(slot);
        return;
    }
    match plank_data::registry::synced_registry(registry).and_then(|r| r.id_of(value)) {
        Some(id) => synched.set(slot, DataValue::Encoded(varint(id))),
        None => synched.reset(slot),
    }
}

/// A small registry id as a `VarInt`.
pub(super) fn varint(id: u32) -> Vec<u8> {
    let mut value = id;
    let mut out = Vec::new();
    loop {
        #[allow(clippy::cast_possible_truncation, reason = "seven bits at a time")]
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// The wire bytes of `OPTIONAL_LIVING_ENTITY_REFERENCE`: present, then the UUID.
fn owner_bytes(uuid: u128) -> Vec<u8> {
    let mut out = Vec::with_capacity(17);
    out.push(1);
    out.extend_from_slice(&uuid.to_be_bytes());
    out
}

/// The mob's sound events: the sound variant's ambient (purr when in love), hurt and death.
pub fn sounds(mob: &Mob, _type_id: i32) -> MobSoundSet {
    let tame = data(&mob.species).is_some_and(|data| data.tame.tame);
    let in_love = mob.mob.ageable.is_some_and(|ageable| ageable.in_love > 0);
    let ambient = if !tame {
        cat_sound(mob, "stray_ambient")
    } else if in_love {
        cat_sound(mob, "purr")
    } else {
        cat_sound(mob, "ambient")
    };
    MobSoundSet {
        ambient,
        hurt: cat_sound(mob, "hurt"),
        death: cat_sound(mob, "death"),
        step: None,
    }
}

/// `minecraft:sound_event` id of the cat's `kind` sound (`ambient`, `hiss`, `eat`, ...) from
/// its sound variant (the baby sounds are the same for every variant).
pub fn cat_sound(mob: &Mob, kind: &str) -> Option<u32> {
    let royal = data(&mob.species).is_some_and(|data| data.sound_variant == "minecraft:royal");
    let prefix = if mob.is_baby() {
        "minecraft:entity.baby_cat"
    } else if royal {
        "minecraft:entity.cat_royal"
    } else {
        "minecraft:entity.cat"
    };
    sound_id(&format!("{prefix}.{kind}"))
}

/// Plays the cat's `kind` sound at it.
fn play_sound(cx: &mut MobCtx<'_>, kind: &str) {
    if let Some(sound) = cat_sound(cx.mob(), kind) {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// `Cat.playEatingSound`: the sound variant's eat sound at volume and pitch 1, with no
/// draws (a silent cat plays nothing).
pub fn play_eating_sound(cx: &mut MobCtx<'_>) {
    play_sound(cx, "eat");
}

/// `Cat.hiss()` of the stored cat `id`: its hiss sound at it (the phantom's cat scare).
pub fn hiss_entity(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if entity.base.silent {
        return;
    }
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some(sound) = cat_sound(mob, "hiss") else {
        return;
    };
    let pos = entity.base.pos;
    world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::Sound {
            sound,
            source: crate::world::events::SoundSource::Neutral,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

/// `isFood`: `#minecraft:cat_food`.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:cat_food")
}

/// `getBaseExperienceReward`: an animal's 1 to 3 (none for a kitten).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `Cat.finalizeSpawn`: the generic part, then the variant pick and the sound variant pick
/// (both from `L`).
fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: plank_types::Vec3,
    _yaw: f32,
) {
    fin.generic(group);
    let block = crate::entity::ai::goal::target::block_of(pos);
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
    let variant =
        super::super::variant::pick(VARIANT_REGISTRY, &context, fin.l()).unwrap_or(DEFAULT_VARIANT);
    let sound = match plank_data::registry::synced_registry(SOUND_VARIANT_REGISTRY) {
        Some(registry) if !registry.is_empty() => {
            let bound = i32::try_from(registry.len()).unwrap_or(1);
            let index = usize::try_from(fin.l().next_int_bounded(bound)).unwrap_or(0);
            registry
                .entry(u32::try_from(index).unwrap_or(0))
                .unwrap_or(DEFAULT_SOUND_VARIANT)
        }
        _ => DEFAULT_SOUND_VARIANT,
    };
    if let Some(data) = data_mut(&mut fin.mob.species) {
        data.variant = variant;
        data.sound_variant = sound;
    }
}

/// `Pose.STANDING`'s enum id.
pub const POSE_STANDING: i32 = 0;
/// `Pose.CROUCHING`'s enum id.
pub const POSE_CROUCHING: i32 = 5;

/// `Cat.customServerAiStep`: the pose and the sprint flag follow the move control's speed
/// modifier (crouching at the tempt speed 0.6, sprinting at 1.33, standing otherwise).
#[allow(
    clippy::float_cmp,
    reason = "vanilla compares the speed modifier exactly"
)]
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>) {
    let travelling_to_target = cx.moves.has_wanted();
    let move_speed = cx.moves.speed_modifier;
    // The standing default covers not travelling and every unmatched speed;
    // travelling at an exact speed picks its case below, in order.
    let mut chosen_pose = POSE_STANDING;
    let mut sprint_flag = false;
    if travelling_to_target {
        match move_speed {
            0.6 => {
                chosen_pose = POSE_CROUCHING;
            }
            1.33 => {
                sprint_flag = true;
            }
            _ => {}
        }
    }
    set_pose(cx.mob, chosen_pose);
    set_sprinting(cx.mob, sprint_flag);
}

/// `setPose(pose)`: the pose metadata, sent on change.
fn set_pose(cx: &mut MobCtx<'_>, pose: i32) {
    let type_id = cx.type_id();
    let Some(slot) = index(type_id, "DATA_POSE") else {
        return;
    };
    cx.base_mut()
        .data
        .set_typed(type_id, slot, DataValue::Int(pose));
}

/// `setSprinting(sprinting)`: bit 3 of the shared flags, the other bits kept.
fn set_sprinting(cx: &mut MobCtx<'_>, sprinting: bool) {
    let type_id = cx.type_id();
    let base = cx.base_mut();
    let Some(slot) = index(type_id, "DATA_SHARED_FLAGS_ID") else {
        return;
    };
    let old = match base.data.get(slot) {
        Some(DataValue::Byte(flags)) => *flags,
        _ => 0,
    };
    let flags = if sprinting { old | 8 } else { old & !8 };
    if flags != old || flags != 0 {
        base.data.set(slot, DataValue::Byte(flags));
    }
}

/// `handleLieDown`: while lying or relaxed, a purr every five ticks (two `E` floats make the
/// pitch), then the lie-down and relax amounts ease towards the flags.
pub fn handle_lie_down(cx: &mut MobCtx<'_>) {
    let (lying, relax) = match data(&cx.mob().species) {
        Some(data) => (data.lying, data.relax_state_one),
        None => return,
    };
    let tick_count = cx.base().tick_count;
    if (lying || relax) && tick_count % 5 == 0 {
        let a = cx.e().next_float();
        let b = cx.e().next_float();
        let pitch = 0.6 + 0.4 * (a - b);
        if let Some(sound) = cat_sound(cx.mob(), "purr") {
            cx.sound(sound, 1.0, pitch);
        }
    }
}

/// The cat hooks of the D1 dispatch.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: plank_types::Vec3,
        yaw: f32,
    ) {
        finalize(fin, group, pos, yaw);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    /// `Animal.checkAnimalSpawnRules` (swamp huts list the cat for natural spawning).
    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        super::super::placement::animal_rule(world, reason, pos)
    }

    fn sounds(&self, mob: &Mob, type_id: i32) -> MobSoundSet {
        sounds(mob, type_id)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        experience_reward(cx)
    }

    fn can_attack(&self, cx: &MobCtx<'_>, target: &crate::entity::ai::LivingFacts) -> bool {
        match data(&cx.mob().species) {
            Some(data) => data.tame.can_attack(cx, target),
            None => crate::entity::ai::targeting::can_attack(cx, target),
        }
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        handle_lie_down(cx);
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut AiCx<'_, '_>,
        _brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        custom_server_ai_step(cx);
    }

    fn remove_when_far_away(
        &self,
        species: &Species,
        named: bool,
        tick_count: i32,
    ) -> Option<bool> {
        let _ = named;
        // `Cat.removeWhenFarAway`: a wild cat older than 2400 ticks despawns.
        data(species).map(|data| !data.tame.tame && tick_count > 2400)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        breed_offspring(cx, partner)
    }
}

/// `registerGoals`: see the module documentation (the feline goal library).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    crate::entity::ai::goal::feline::register_cat_goals(ai, type_id);
}

/// `getBreedOffspring`: a kitten whose variant draws `E.nextBoolean()` between its parents',
/// whose collar is the mixed colour and whose owner is the first parent's.
fn breed_offspring(cx: &mut MobCtx<'_>, partner: i32) -> super::super::breeding::BreedOffspring {
    use super::super::breeding::BreedOffspring;

    let type_id = cx.type_id();
    let pos = cx.base().pos;
    let own = match data(&cx.mob().species) {
        Some(data) => data.clone(),
        None => return BreedOffspring::Generic,
    };
    let theirs = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
    {
        Some(crate::entity::EntityKind::Mob(mob)) => data(&mob.species).cloned(),
        _ => None,
    };
    // The parent entity random's draws first, as vanilla's `getBreedOffspring` (the child
    // constructor draws from its own random there): the variant boolean, then the collar mix
    // from `L` when the first parent is tame.
    let (variant, collar) = match &theirs {
        Some(theirs) => {
            let first = cx.e().next_boolean();
            let collar = if own.tame.tame {
                Some(sheep::mixed_color(
                    own.collar_color,
                    theirs.collar_color,
                    cx.l(),
                ))
            } else {
                None
            };
            (if first { own.variant } else { theirs.variant }, collar)
        }
        None => (own.variant, None),
    };
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    if let crate::entity::EntityKind::Mob(mob) = &mut child.kind
        && let Species::Cat(data) = &mut mob.species
    {
        data.variant = variant;
        if let Some(collar) = collar {
            data.collar_color = collar;
        }
        if own.tame.tame {
            data.tame.owner = own.tame.owner;
            data.tame.tame = true;
        }
    }
    super::super::spawn::sync_data(&mut child);
    BreedOffspring::Child(Box::new(child))
}

#[cfg(test)]
#[path = "cat/goals.rs"]
mod goals;
#[cfg(test)]
#[path = "cat/tests.rs"]
mod tests;
