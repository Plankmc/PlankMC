//! The shared nautilus base (M11d NT): `AbstractNautilus`'s state and behaviour, used by
//! the living nautilus ([`super::nautilus`]) and the zombie nautilus
//! ([`super::zombie_nautilus`]).
//!
//! **Record** ([`NautilusBase`]): the tamable base's `Owner`/`Sitting` ([`TameData`]), the
//! synched dash flag and its cooldown, the pending jump scale and the in-water flag read by
//! the ridden speed (none of the last four is saved).
//!
//! **Synched**: `DASH` (the dash flag); the zombie nautilus's variant is its own kind's.
//!
//! **Behaviour**: taming with `#minecraft:nautilus_taming_items` (a third of the tries),
//! feeding with `#minecraft:nautilus_food` (a bucket food leaves a water bucket, the caller),
//! the saddle and body armour on a tamed adult, riding with the look-based input, the dash on
//! the jump key, the breath-of-the-nautilus effect for the rider, the air supply, and anger at
//! an attacker.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;

use super::super::saddle;
use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::tame::TameData;
use super::super::{Mob, MobCtx};
use super::cow::{hand_item, item_tagged};
use crate::entity::EntityRef;
use crate::entity::ai::Navigator;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::mount::mount_player;
use crate::entity::players::PlayerChange;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, post_equip_event};

/// `AbstractNautilus`'s shared fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NautilusBase {
    /// `TamableAnimal`: `Owner` and `Sitting`.
    pub tame: TameData,
    /// `DASH` (synched): the dash in progress.
    pub dash: bool,
    /// `dashCooldown` (not saved).
    pub dash_cooldown: i32,
    /// `playerJumpPendingScale` (not saved).
    pub player_jump_pending_scale: f32,
    /// `isInWater()` of this tick (not saved): the ridden speed (the hook has no world).
    pub in_water: bool,
    /// `isMobControlled()`: the first passenger is a mob (not saved; the zombie nautilus's
    /// leash rule reads it).
    pub mob_controlled: bool,
}

impl NautilusBase {
    /// `readAdditionalSaveData`'s shared part: the tamable base.
    pub fn load(&mut self, nbt: &Compound) {
        self.tame.load(nbt);
    }

    /// `addAdditionalSaveData`'s shared part: the tamable base.
    pub fn save(&self, out: &mut Compound) {
        self.tame.save(out);
    }

    /// `isTame`.
    pub fn is_tame(&self) -> bool {
        self.tame.tame
    }
}

/// The NBT keys the shared base owns.
pub const KEYS: &[&str] = &["Owner", "Sitting"];

/// Writes the shared synched values into `synched`: the dash flag (a false default stays
/// unset).
pub fn sync_data(type_id: i32, base: &NautilusBase, synched: &mut SynchedData) {
    // `TamableAnimal`: the flags byte (bit 0 the sitting pose, bit 2 tame).
    if let Some(slot) = index(type_id, "DATA_FLAGS_ID") {
        let flags = u8::from(base.tame.sitting) | (u8::from(base.tame.tame) << 2);
        if flags == 0 {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Byte(flags));
        }
    }
    if let Some(slot) = index(type_id, "DASH") {
        if base.dash {
            synched.set(slot, DataValue::Boolean(true));
        } else {
            synched.reset(slot);
        }
    }
}

/// `NautilusAi.TIME_BETWEEN_NON_PLAYER_ATTACKS`: 2400 to 3600 ticks.
pub const TIME_BETWEEN_NON_PLAYER_ATTACKS: (i32, i32) = (2400, 3600);

/// `NautilusAi.initMemories(this, level.getRandom())` (the abstract nautilus's finalize part):
/// the attack target cooldown from `L`, `UniformInt(2400, 3600)`.
pub(crate) fn init_memories(fin: &mut Finalize<'_, '_>) {
    let cooldown = fin.l().next_int_bounded(
        TIME_BETWEEN_NON_PLAYER_ATTACKS.1 - TIME_BETWEEN_NON_PLAYER_ATTACKS.0 + 1,
    ) + TIME_BETWEEN_NON_PLAYER_ATTACKS.0;
    if let Some(ai) = fin.mob.ai.as_deref_mut()
        && let Some(brain) = ai.brain.as_deref_mut()
    {
        brain.memories.set(
            crate::entity::ai::brain::memory::MemoryId::AttackTargetCooldown,
            crate::entity::ai::brain::memory::MemoryValue::Int(cooldown),
        );
    }
}

/// `isFood`: `#minecraft:nautilus_food` (it contains every taming item too).
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:nautilus_food")
}

/// Whether `item` is a `#minecraft:nautilus_taming_items` item.
pub fn is_taming_item(item: ItemId) -> bool {
    item_tagged(item, "minecraft:nautilus_taming_items")
}

/// `AbstractNautilus.isFood` for one mob: a wild adult accepts only its taming
/// items; a tame mob or a baby takes the whole `#minecraft:nautilus_food`.
pub fn is_food_for(mob: &Mob, item: ItemId) -> bool {
    let tame = nautilus_base(mob).is_some_and(NautilusBase::is_tame);
    if !tame && !mob.is_baby() {
        is_taming_item(item)
    } else {
        is_food(item)
    }
}

/// Whether `item` is a `#minecraft:nautilus_bucket_food` item (its use leaves a water bucket).
pub fn is_bucket_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:nautilus_bucket_food")
}

/// `AbstractNautilus.mobInteract` for either nautilus: taming, feeding, the saddle and body
/// armour, and the ride. Its `interact` marks the mob persistent first.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    cx.mob_mut().mob.persistence_required = true;
    if cx.mob().is_baby() {
        return super::super::breeding::interact(cx, player, hand);
    }
    let sneaking = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .is_some_and(|facts| facts.sneaking);
    let item = hand_item(cx, player, hand).unwrap_or(ItemId::AIR);
    let tame = cx
        .mob()
        .species
        .nautilus_base()
        .is_some_and(NautilusBase::is_tame);
    if tame && sneaking {
        // `openCustomInventoryScreen`: the mount screen (the app opens it).
        return InteractionResult::Success(SwingSource::Server);
    }
    if item != ItemId::AIR {
        if !tame && item_tagged(item, "minecraft:nautilus_taming_items") {
            try_to_tame(cx, player);
            return InteractionResult::Success(SwingSource::Server);
        }
        if is_food_for(cx.mob(), item) && cx.mob().living.health < cx.mob().living.max_health() {
            feed(cx, item);
            return InteractionResult::Success(SwingSource::Server);
        }
        if item.name() == "minecraft:saddle" && saddle::equip_saddle(cx) {
            return InteractionResult::Success(SwingSource::Client);
        }
        if equippable_in_body(item, cx.type_id())
            && cx.mob().mob.equipment.get(EquipmentSlot::Body).is_empty()
            && tame
        {
            let armor = ItemStack::of(item, 1);
            let equipment = &mut cx.mob_mut().mob.equipment;
            let old = equipment.set(EquipmentSlot::Body, armor.clone());
            let wearer = EntityRef::Stored(cx.id);
            post_equip_event(&mut *cx.world, wearer, EquipmentSlot::Body, &old, &armor);
            return InteractionResult::Success(SwingSource::Client);
        }
    }
    if tame && !sneaking && !is_food_for(cx.mob(), item) {
        do_player_ride(cx, player);
        return InteractionResult::Success(SwingSource::Client);
    }
    // `super.mobInteract`: the animal's breeding core.
    super::super::breeding::interact(cx, player, hand)
}

/// `TamableAnimal.tryToTame(player)`: one in three tames, the heart or smoke event and the
/// eating sound either way.
fn try_to_tame(cx: &mut MobCtx<'_>, player: i32) {
    if cx.e().next_int(3) == 0 {
        set_tame(cx, player);
        if let Some(ai) = cx.mob_mut().ai.as_deref_mut() {
            ai.navigation.stop();
        }
        cx.entity_event(7);
    } else {
        cx.entity_event(6);
    }
    play_eating_sound(cx);
}

/// `TamableAnimal.tame(player)`.
fn set_tame(cx: &mut MobCtx<'_>, player: i32) {
    let uuid = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .map(|facts| facts.uuid);
    let type_id = cx.type_id();
    let updated = if let Some(base) = cx.mob_mut().species.nautilus_base_mut() {
        base.tame.set_owner(uuid);
        base.tame.tame = true;
        Some(base.clone())
    } else {
        None
    };
    if let Some(base) = updated {
        sync_data(type_id, &base, &mut cx.base_mut().data);
    }
    let fact = super::super::tame::fact_of_cx(cx);
    cx.world.context().award.tamed_animal(player, &fact);
}

/// `TamableAnimal.feed(player, hand, stack, 2.0, 1.0)`: heal by the food's nutrition doubled,
/// then the eating sound.
fn feed(cx: &mut MobCtx<'_>, item: ItemId) {
    let heal = 2.0 * nutrition(item);
    let id = cx.id;
    super::super::living::with_living(cx.world, id, |state, ctx| {
        crate::living::damage::heal(state, ctx, heal);
    });
    play_eating_sound(cx);
}

/// The food component's nutrition of `item` (0 without one).
#[allow(
    clippy::cast_precision_loss,
    reason = "a food's nutrition is a small int"
)]
fn nutrition(item: ItemId) -> f32 {
    match ItemStack::of(item, 1).get(plank_items::ComponentType::FOOD) {
        Some(plank_items::ComponentValue::Food(food)) => food.nutrition as f32,
        _ => 0.0,
    }
}

/// `AbstractNautilus.playEatingSound`: the baby's, the zombie's or the nautilus's eat sound.
fn play_eating_sound(cx: &mut MobCtx<'_>) {
    let sound = match cx.mob().species {
        super::super::species::Species::ZombieNautilus(_) => "minecraft:entity.zombie_nautilus.eat",
        _ if cx.mob().is_baby() => "minecraft:entity.baby_nautilus.eat",
        _ => "minecraft:entity.nautilus.eat",
    };
    if let Some(sound) = sound_id(sound) {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// `AbstractNautilus.doPlayerRide(player)`: the player mounts; an empty vehicle clears the
/// home.
fn do_player_ride(cx: &mut MobCtx<'_>, player: i32) {
    if cx.base().vehicle.is_none() {
        let _ = mount_player(cx.world, cx.players, player, cx.id);
    }
    if cx.base().passenger_ids.is_empty() {
        cx.mob_mut().mob.home = None;
    }
}

/// Whether `item` equips in the body slot of the nautilus type `type_id`: the item's
/// `equippable` component names the body slot and allows that type.
fn equippable_in_body(item: ItemId, type_id: i32) -> bool {
    use plank_items::registry::{EntityTypes, HolderSet, Ref};
    let stack = ItemStack::of(item, 1);
    let Some(equippable) = crate::menu::slot::equippable(&stack) else {
        return false;
    };
    if equippable.slot != EquipmentSlot::Body {
        return false;
    }
    let Some(set) = &equippable.allowed_entities else {
        return true;
    };
    let Some(id) = crate::entity::types::type_name(type_id)
        .and_then(Ref::<EntityTypes>::from_name)
        .map(Ref::id)
    else {
        return false;
    };
    match set {
        HolderSet::Direct(_) => set.contains_direct(id),
        HolderSet::Tag(tag) => {
            plank_data::tags::registry_tag("minecraft:entity_type", tag.as_str())
                .is_some_and(|tag| tag.contains(id))
        }
    }
}

/// `Saddleable.isSaddleable`'s kind part: a tamed nautilus.
pub fn can_use_saddle(mob: &Mob) -> bool {
    mob.species
        .nautilus_base()
        .is_some_and(NautilusBase::is_tame)
}

/// `PlayerRideableJumping.canJump`: saddled.
pub fn can_jump(mob: &Mob) -> bool {
    saddle::is_saddled(mob)
}

/// `onPlayerJump(jumpAmount)`: with a saddle and no dash cooldown, store the charge.
pub fn on_player_jump(cx: &mut MobCtx<'_>, power: i32) {
    if !saddle::is_saddled(cx.mob()) {
        return;
    }
    let cooldown = nautilus_base(cx.mob()).map_or(0, |base| base.dash_cooldown);
    if cooldown > 0 {
        return;
    }
    let scale = crate::entity::riding::jump_pending_scale(power);
    if let Some(base) = nautilus_base_mut(cx) {
        base.player_jump_pending_scale = scale;
    }
}

/// `handleStartJump(jumpScale)`: the dash sound, the entity-action game event and the dash on.
pub fn handle_start_jump(cx: &mut MobCtx<'_>, _scale: f32) {
    if let Some(sound) = dash_sound(cx.mob()).and_then(sound_id) {
        cx.sound(sound, 1.0, 1.0);
    }
    cx.game_event(GameEvent::ENTITY_ACTION);
    set_dash(cx, true);
}

/// `handleStopJump`: nothing.
pub fn handle_stop_jump(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `getRiddenInput(controller, selfInput)`: strafe from the rider's keys; forward and up
/// from the rider's pitch when moving forward or backward (halved when backing up).
pub fn ridden_input(
    _mob: &Mob,
    input: crate::entity::riding::RideInput,
    _game_time: i64,
) -> plank_types::Vec3 {
    let strafe = f64::from(input.xxa());
    let mut forward = 0.0_f64;
    let mut up = 0.0_f64;
    if input.zza() != 0.0 {
        #[allow(clippy::cast_possible_truncation)]
        const RADIANS: f32 = (std::f64::consts::PI / 180.0) as f32;
        let radians = input.rider_pitch * RADIANS;
        let mut forward_look = crate::util::mth::cos(radians);
        let mut up_look = -crate::util::mth::sin(radians);
        if input.zza() < 0.0 {
            forward_look *= -0.5;
            up_look *= -0.5;
        }
        forward = f64::from(forward_look);
        up = f64::from(up_look);
    }
    plank_types::Vec3::new(strafe, up, forward)
}

/// `getRiddenSpeed(controller)`: the movement speed times 0.0325 in water, 0.02 on land.
pub fn ridden_speed(mob: &Mob) -> f32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let movement = mob.living.attributes.value("minecraft:movement_speed") as f32;
    if nautilus_base(mob).is_some_and(|base| base.in_water) {
        0.0325 * movement
    } else {
        0.02 * movement
    }
}

/// `tickRidden(controller, riddenInput)`: the rider's look turns the nautilus; a pending
/// jump launches the dash.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, _input: plank_types::Vec3) {
    let (yaw, pitch) = cx
        .players
        .living(rider)
        .map_or((0.0, 0.0), |living| (living.yaw, living.pitch));
    let rotation_pitch = pitch * 0.5;
    let diff = crate::entity::ai::control::wrap_degrees(yaw - cx.base().yaw);
    let new_yaw = cx.base().yaw + diff * 0.5;
    {
        let base = cx.base_mut();
        base.yaw = new_yaw;
        base.pitch = rotation_pitch;
        base.old_yaw = new_yaw;
    }
    {
        let mob = cx.mob_mut();
        mob.mob.body.head_yaw = new_yaw;
        mob.mob.body.old_head_yaw = new_yaw;
        mob.mob.body.body_yaw = new_yaw;
        mob.mob.body.old_body_yaw = new_yaw;
    }
    // The authoritative instance is the server: a charged jump executes now.
    let pending = nautilus_base(cx.mob()).map_or(0.0, |base| base.player_jump_pending_scale);
    if pending > 0.0 {
        execute_riders_jump(cx, pending, rider);
    }
    if let Some(base) = nautilus_base_mut(cx) {
        base.player_jump_pending_scale = 0.0;
    }
}

/// `executeRidersJump(amount, controller)`: the look impulse scaled by the water momentum,
/// the movement speed and the block speed factor; then the cooldown and the dash flag.
fn execute_riders_jump(cx: &mut MobCtx<'_>, amount: f32, rider: i32) {
    let (yaw, pitch) = cx
        .players
        .living(rider)
        .map_or((0.0, 0.0), |living| (living.yaw, living.pitch));
    let look = crate::interaction::clip::view_vector(pitch, yaw);
    let in_water = cx.base().physics.in_water;
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let movement = cx.mob().living.attributes.value("minecraft:movement_speed") as f32;
    let factor = block_speed_factor(cx);
    let momentum = if in_water { 1.2 } else { 0.5 };
    let scale = f64::from(momentum * amount * movement * factor);
    let motion = cx.base().motion;
    cx.base_mut().motion = plank_types::Vec3::new(
        motion.x + look.x * scale,
        motion.y + look.y * scale,
        motion.z + look.z * scale,
    );
    if let Some(base) = nautilus_base_mut(cx) {
        base.dash_cooldown = DASH_COOLDOWN_TICKS;
        base.dash = true;
    }
    cx.base_mut().needs_sync = true;
}

/// `AbstractNautilus.DASH_COOLDOWN_TICKS`.
pub const DASH_COOLDOWN_TICKS: i32 = 40;

/// `getBlockSpeedFactor` of the mob in `cx`.
fn block_speed_factor(cx: &MobCtx<'_>) -> f32 {
    let Some(entity) = cx.entity() else {
        return 1.0;
    };
    let facts = crate::entity::physics::movement::MoveFacts::of(entity);
    crate::entity::physics::movement::block_speed_factor(
        cx.world.as_dyn(),
        entity.base.pos,
        None,
        &facts,
    )
}

/// `AbstractNautilus.tick`'s dash timers and ready sound.
pub fn tick_dash(cx: &mut MobCtx<'_>) {
    let (dashing, mut cooldown) =
        nautilus_base(cx.mob()).map_or((false, 0), |base| (base.dash, base.dash_cooldown));
    if dashing && cooldown < 35 {
        set_dash(cx, false);
    }
    if cooldown > 0 {
        cooldown -= 1;
        if cooldown == 0
            && let Some(sound) = dash_ready_sound(cx.mob()).and_then(sound_id)
        {
            cx.sound(sound, 1.0, 1.0);
        }
    }
    if let Some(base) = nautilus_base_mut(cx) {
        base.dash_cooldown = cooldown;
    }
}

/// Sets the dash flag and its synched value.
pub fn set_dash(cx: &mut MobCtx<'_>, dashing: bool) {
    let type_id = cx.type_id();
    if let Some(base) = nautilus_base_mut(cx) {
        base.dash = dashing;
    }
    if let Some(base) = nautilus_base(cx.mob()).cloned() {
        sync_data(type_id, &base, &mut cx.base_mut().data);
    }
}

/// `AbstractNautilus.tick`'s rider effect: the first rider, a player, gets
/// breath-of-the-nautilus for 60 ticks, refreshed every 40 game ticks.
pub fn apply_rider_effect(cx: &mut MobCtx<'_>) {
    let Some(rider) = cx.base().passenger_ids.first().copied() else {
        return;
    };
    let Some(id) = plank_data::effects::mob_effect_id("minecraft:breath_of_the_nautilus") else {
        return;
    };
    let Some(living) = cx.players.living(rider) else {
        return;
    };
    let refresh = cx.game_time() % 40 == 0;
    let has = living
        .effect_levels
        .iter()
        .any(|(effect, _, duration)| *effect == u32::from(id) && *duration > 0);
    if !has || refresh {
        let instance =
            crate::living::effects::MobEffectInstance::with_flags(u32::from(id), 60, 0, true, true);
        let change = PlayerChange::AddEffect {
            effect: instance,
            source: None,
        };
        let MobCtx { world, players, .. } = cx;
        players.apply(&mut **world, rider, change);
    }
}

/// `handleAirSupply` for the nautilus after its base tick (`after_base_tick`): in water the
/// air is full; out of water the pre-tick air drops by one, at −20 it is emptied and hurts
/// 2.0 (`dry_out`).
pub fn handle_air_supply(world: &mut dyn BlockWorld, id: i32, pre_tick_air: i32, in_water: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let alive = entity.base.is_alive() && mob.living.health > 0.0;
    if mob.mob.no_ai || !alive {
        return;
    }
    let mut dried = false;
    let air = if in_water {
        crate::living::state::MAX_AIR
    } else {
        let air = pre_tick_air - 1;
        if air <= -20 {
            dried = true;
            0
        } else {
            air
        }
    };
    let base = &mut entity.base;
    if base.air != air {
        base.air = air;
        if let Some(slot) = index(base.type_id, "DATA_AIR_SUPPLY_ID") {
            base.data.set(slot, DataValue::Int(air));
        }
    }
    if dried {
        super::super::living::hurt_stored(world, id, &DamageSource::of("minecraft:dry_out"), 2.0);
    }
}

/// `AbstractNautilus.hurtServer`'s part after the hurt: an attacker is noted as an anger
/// target for 400 ticks.
pub fn anger_at_attacker(cx: &mut MobCtx<'_>, source: &DamageSource) {
    let Some(causing) = source.causing else {
        return;
    };
    if !cx.living(causing).is_some_and(|facts| facts.alive) {
        return;
    }
    let Some(uuid) = crate::entity::mob::anger::uuid_of(cx, causing) else {
        return;
    };
    if let Some(brain) = cx
        .mob_mut()
        .ai
        .as_deref_mut()
        .and_then(|ai| ai.brain.as_deref_mut())
    {
        // The brain provider registers `angry_at` in vanilla; the spec has no memory list,
        // so it is registered on first use (an empty slot is invisible).
        brain
            .memories
            .register(crate::entity::ai::brain::memory::MemoryId::AngryAt);
        brain.memories.set_with_expiry(
            crate::entity::ai::brain::memory::MemoryId::AngryAt,
            crate::entity::ai::brain::memory::MemoryValue::Uuid(uuid),
            400,
        );
    }
}

/// `AbstractNautilus.tick`'s species part: the dash timers, then the rider's breath effect.
/// It also remembers whether a mob rides it (`isMobControlled`, the zombie's leash rule).
pub fn post_tick(cx: &mut MobCtx<'_>) {
    tick_dash(cx);
    apply_rider_effect(cx);
    let mob_controlled = cx.base().passenger_ids.first().is_some_and(|first| {
        matches!(
            cx.world
                .context_ref()
                .entities
                .get(*first)
                .map(|entity| &entity.kind),
            Some(crate::entity::EntityKind::Mob(_))
        )
    });
    if let Some(base) = nautilus_base_mut(cx) {
        base.mob_controlled = mob_controlled;
    }
}

/// The species part before the living tick: remember the fluid state for the ridden speed
/// (`isInWater`, read from the block at the mob rather than the previous tick's contact flag,
/// which a fresh mob does not have yet).
pub fn pre_tick(cx: &mut MobCtx<'_>) {
    let block = cx.base().block_pos();
    let in_water = cx.base().physics.in_water
        || crate::fluids::state::fluid_state(cx.world.state(block)).is_water();
    if let Some(base) = nautilus_base_mut(cx) {
        base.in_water = in_water;
    }
}

/// The nautilus's ambient, hurt and death sounds: the underwater form in water, the on-land
/// form otherwise (the baby's for a baby nautilus; the zombie has no baby).
pub fn sounds(mob: &Mob, zombie: bool) -> MobSoundSet {
    let prefix = if zombie {
        "minecraft:entity.zombie_nautilus"
    } else if mob.is_baby() {
        "minecraft:entity.baby_nautilus"
    } else {
        "minecraft:entity.nautilus"
    };
    let land = if mob
        .species
        .nautilus_base()
        .is_some_and(|base| base.in_water)
    {
        ""
    } else {
        "_land"
    };
    MobSoundSet {
        ambient: sound_id(&format!("{prefix}.ambient{land}")),
        hurt: sound_id(&format!("{prefix}.hurt{land}")),
        death: sound_id(&format!("{prefix}.death{land}")),
        step: None,
    }
}

/// The dash sound of the kind: the underwater form in water, the on-land form otherwise.
pub fn dash_sound(mob: &Mob) -> Option<&'static str> {
    let underwater = mob
        .species
        .nautilus_base()
        .is_some_and(|base| base.in_water);
    let zombie = matches!(
        mob.species,
        super::super::species::Species::ZombieNautilus(_)
    );
    Some(match (zombie, underwater) {
        (true, true) => "minecraft:entity.zombie_nautilus.dash",
        (true, false) => "minecraft:entity.zombie_nautilus.dash_land",
        (false, true) => "minecraft:entity.nautilus.dash",
        (false, false) => "minecraft:entity.nautilus.dash_land",
    })
}

/// The dash-ready sound of the kind: the underwater form in water, the on-land form
/// otherwise.
pub fn dash_ready_sound(mob: &Mob) -> Option<&'static str> {
    let underwater = mob
        .species
        .nautilus_base()
        .is_some_and(|base| base.in_water);
    let zombie = matches!(
        mob.species,
        super::super::species::Species::ZombieNautilus(_)
    );
    Some(match (zombie, underwater) {
        (true, true) => "minecraft:entity.zombie_nautilus.dash_ready",
        (true, false) => "minecraft:entity.zombie_nautilus.dash_ready_land",
        (false, true) => "minecraft:entity.nautilus.dash_ready",
        (false, false) => "minecraft:entity.nautilus.dash_ready_land",
    })
}

/// The nautilus base of `mob`, if it is a nautilus.
pub const fn nautilus_base(mob: &Mob) -> Option<&NautilusBase> {
    mob.species.nautilus_base()
}

/// The nautilus base of `cx`'s mob, mutable.
fn nautilus_base_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut NautilusBase> {
    cx.mob_mut().species.nautilus_base_mut()
}

/// The nautilus base's finalize: the brain memory from `L`, then the ageable and `Mob` parts.
pub(crate) fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData) {
    init_memories(fin);
    fin.generic(group);
}

/// `AbstractNautilus.checkRestriction` (from its `customServerAiStep`, after the brain
/// tick): a tamed, unleashed, unridden nautilus keeps a home radius, 32 unsaddled or 16
/// otherwise, moved when it strays 8 blocks past it.
pub fn check_restriction(cx: &mut MobCtx<'_>) {
    let tame = cx
        .mob()
        .species
        .nautilus_base()
        .is_some_and(NautilusBase::is_tame);
    if cx.mob().mob.leash.is_some() || cx.base().vehicle.is_some() || !tame {
        return;
    }
    let radius =
        if !cx.mob().is_baby() && cx.mob().mob.equipment.get(EquipmentSlot::Saddle).is_empty() {
            32
        } else {
            16
        };
    let pos = cx.base().block_pos();
    let needs = match cx.mob().mob.home {
        None => true,
        Some((home, home_radius)) => {
            let (dx, dy, dz) = (
                i64::from(home.x - pos.x),
                i64::from(home.y - pos.y),
                i64::from(home.z - pos.z),
            );
            let dist_sqr = dx * dx + dy * dy + dz * dz;
            let limit = i64::from(radius + 8);
            dist_sqr >= limit * limit || radius != home_radius
        }
    };
    if needs {
        cx.mob_mut().mob.home = Some((pos, radius));
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::EntityKind;
    use crate::entity::events::EntityEvent;
    use crate::entity::mob::species::Species;
    use crate::world::memory::{MemoryPlayers, MemoryWorld};

    /// The dash timers: a dash still near its full cooldown keeps running and
    /// ticks down; below the clear threshold the dash ends before the
    /// countdown, which never drops below zero and sounds ready only when a
    /// step lands exactly on zero.
    #[test]
    fn tick_dash_counts_down_and_clears_below_threshold() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let at = Vec3::new(8.5, 64.0, 8.5);
        for (dashing, cooldown, want_dash, want_cooldown, want_ready) in [
            (true, 36, true, 35, false),
            (true, 35, true, 34, false),
            (true, 1, false, 0, true),
            (true, 0, false, 0, false),
            (false, 5, false, 4, false),
            (false, 1, false, 0, true),
        ] {
            let mut world = MemoryWorld::new();
            let id = world.add_mob("minecraft:nautilus", at);
            if let Some(entity) = world.context().entities.get_mut(id)
                && let EntityKind::Mob(mob) = &mut entity.kind
                && let Species::Nautilus(data) = &mut mob.species
            {
                data.base.dash = dashing;
                data.base.dash_cooldown = cooldown;
            }
            let _ = world.context().events.entities.take();
            let mut players = MemoryPlayers::new();
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            tick_dash(&mut cx);
            let ready = cx
                .world
                .context_ref()
                .events
                .entities
                .events()
                .iter()
                .filter(|event| matches!(event, EntityEvent::Sound { .. }))
                .count();
            let base = nautilus_base(cx.mob()).expect("a nautilus");
            assert_eq!(
                (base.dash, base.dash_cooldown),
                (want_dash, want_cooldown),
                "dash={dashing} cooldown={cooldown}"
            );
            assert_eq!(
                ready,
                usize::from(want_ready),
                "dash={dashing} cooldown={cooldown}"
            );
        }
    }
}
