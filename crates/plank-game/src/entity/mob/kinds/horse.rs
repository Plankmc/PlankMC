//! `minecraft:horse` (M11d HA): the horse's attributes, variant and markings, taming,
//! feeding, saddle and body armour, riding and jump bar, and its offspring genetics.
//!
//! **Attributes** ([`super::abstract_horse::randomize_attributes`]): `finalizeSpawn` draws the
//! variant and markings from the level random `L`, then the maximum health, movement speed
//! and jump strength in vanilla's order.
//!
//! **Variant** (`Variant`, synched `DATA_ID_TYPE_VARIANT`): the colour id in the low byte and
//! the markings id in the second byte (`colour | markings << 8`); seven colours and five
//! markings.
//!
//! **Interaction** (`mobInteract`): food heals, grows a foal and raises the temper; an
//! untamed horse rears when something other than food is used on it; a tamed one opens its
//! inventory on a sneak-use, takes a saddle or body armour, and otherwise mounts the player.
//!
//! **Riding**: the rider's look turns the horse (`tickRidden`), the input is halved sideways
//! and a quarter backwards, the speed is the movement speed attribute, and the jump bar
//! charges `playerJumpPendingScale`; a charged jump launches on the next ground tick. An
//! untamed horse throws its rider after a failed taming roll and raises its temper.
//!
//! **Saving**: the `AbstractHorse` keys live in [`HorseData`]; the plain horse adds `Variant`.

use plank_items::ItemId;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::spawn::{AgeableGroup, Finalize, HorseGroup, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::abstract_horse::{self, HorseData};
use super::horse::goals::{HorseGoal, MountPanicGoal, RandomStandGoal, RunAroundLikeCrazyGoal};
use crate::attribute::map::AttributeMap;
use crate::entity::EntityRef;
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, TemptGoal};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::riding::jump_pending_scale;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, post_equip_event};

/// `Horse.Variant` ids: seven coat colours.
pub const VARIANTS: usize = 7;
/// `Horse.Markings` ids: five markings.
pub const MARKINGS: usize = 5;

/// `Horse.hurtArmor`: only the body slot (the horse wears no other armour).
pub const HURT_ARMOR_SLOTS: [EquipmentSlot; 1] = [EquipmentSlot::Body];

/// The `DATA_ID_FLAGS` bit of the eating flag.
const FLAG_BRED: u8 = 8;
const FLAG_EATING: u8 = 16;
const FLAG_TAME: u8 = 2;
const FLAG_STANDING: u8 = 32;
const FLAG_OPEN_MOUTH: u8 = 64;

/// `Horse`'s hooks: HA overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn player_controls(&self, mob: &super::super::Mob, _hands: &[plank_items::ItemId]) -> bool {
        super::abstract_horse::player_controls(mob)
    }
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        finalize(fin, group);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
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

    fn pre_ai_step(&self, cx: &mut MobCtx<'_>) {
        pre_ai_step(cx);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        post_tick(cx);
    }

    fn after_hurt(
        &self,
        cx: &mut MobCtx<'_>,
        _source: &crate::living::damage::DamageSource,
        outcome: &crate::living::damage::HurtOutcome,
    ) {
        if outcome.hurt {
            after_hurt(cx);
        }
    }

    fn is_food(&self, item: ItemId) -> bool {
        abstract_horse::is_food(item)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds(mob)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn can_use_saddle(&self, mob: &Mob) -> bool {
        can_use_saddle(mob)
    }

    fn can_jump(&self, mob: &Mob) -> bool {
        can_jump(mob)
    }

    fn on_player_jump(&self, cx: &mut MobCtx<'_>, power: i32) {
        on_player_jump(cx, power);
    }

    fn handle_start_jump(&self, cx: &mut MobCtx<'_>, scale: f32) {
        handle_start_jump(cx, scale);
    }

    fn handle_stop_jump(&self, cx: &mut MobCtx<'_>) {
        handle_stop_jump(cx);
    }

    fn tick_ridden(&self, cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
        tick_ridden(cx, rider, input);
    }

    fn ridden_input(
        &self,
        mob: &Mob,
        input: crate::entity::riding::RideInput,
        _game_time: i64,
    ) -> Vec3 {
        ridden_input(mob, input)
    }

    fn ridden_speed(&self, mob: &Mob, _rider_sprinting: bool) -> f32 {
        ridden_speed(mob)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        get_breed_offspring(cx, partner)
    }

    fn can_mate(&self, cx: &MobCtx<'_>, partner: i32) -> bool {
        can_mate(cx, partner)
    }
}

/// The NBT keys the kind's codec owns (the `AbstractHorse` keys are in [`HorseData`]).
pub const KEYS: &[&str] = &[
    "Owner",
    "Tame",
    "Bred",
    "EatingHaystack",
    "Temper",
    "Variant",
    // The legacy equipment keys read by `convert_legacy_equipment`.
    "SaddleItem",
    "ArmorItem",
];

/// `registerGoals`: the horse family's goals in vanilla's call order (the order the trace
/// lines list them): the `AbstractHorse` goals, then `addBehaviourGoals`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(
        1,
        GoalKind::Horse(HorseGoal::RunAroundLikeCrazy(RunAroundLikeCrazyGoal::new(
            1.2,
        ))),
    );
    goals.add(2, GoalKind::Breed(BreedGoal::new(1.0)));
    goals.add(4, GoalKind::FollowParent(FollowParentGoal::new(1.0)));
    goals.add(
        6,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.7)),
    );
    goals.add(
        7,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    // `canPerformRearing` is true for the horse family.
    goals.add(
        9,
        GoalKind::Horse(HorseGoal::RandomStand(RandomStandGoal::new())),
    );
    goals.add(0, GoalKind::Float(float));
    goals.add(
        1,
        GoalKind::Horse(HorseGoal::MountPanic(MountPanicGoal::new(1.2))),
    );
    goals.add(
        3,
        GoalKind::Tempt(TemptGoal::for_tag(
            1.25,
            "minecraft:horse_tempt_items",
            false,
        )),
    );
    let _ = type_id;
}

/// `Horse.finalizeSpawn` then `AbstractHorse.finalizeSpawn`: the group's variant or a drawn
/// one from `L` (a `HorseGroupData` shared by the herd), the markings from `L`, the group data
/// (a horse group's 0.05 baby chance), the attribute draws, then the ageable and `Mob` parts.
pub(crate) fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData) {
    let colour = if let Some(horse) = group.horse {
        horse.variant
    } else {
        let colour = fin
            .l()
            .next_int_bounded(i32::try_from(VARIANTS).unwrap_or(7));
        group.horse = Some(HorseGroup { variant: colour });
        colour
    };
    let markings = fin
        .l()
        .next_int_bounded(i32::try_from(MARKINGS).unwrap_or(5));
    if let Species::Horse(data) = &mut fin.mob.species {
        data.variant = Some(packed_variant(colour, markings));
    }
    // `HorseGroupData` is an `AgeableMobGroupData(true)`: shouldSpawnBaby with the 0.05 chance.
    group.ageable.get_or_insert(AgeableGroup::default());
    let (random, mob) = fin.level_and_mob();
    abstract_horse::randomize_attributes(&mut mob.living.attributes, random);
    fin.ageable(group);
    fin.mob_part();
}

/// The packed `Variant`: the colour in the low byte, the markings in the second.
pub const fn packed_variant(colour: i32, markings: i32) -> i32 {
    (colour & 0xff) | ((markings << 8) & 0xff00)
}

/// The colour of a packed variant.
pub const fn variant_colour(packed: i32) -> i32 {
    packed & 0xff
}

/// The markings of a packed variant.
pub const fn variant_markings(packed: i32) -> i32 {
    (packed & 0xff00) >> 8
}

/// The horse base fields of `mob`: every horse-family kind (the horse, the chested horses,
/// the undead horses and the llamas), so one implementation of the abstract horse behaviour
/// serves them all.
fn horse_of(mob: &Mob) -> Option<&HorseData> {
    abstract_horse::with_horse(mob, |horse| horse)
}

fn horse_of_mut(mob: &mut Mob) -> Option<&mut HorseData> {
    abstract_horse::with_horse_mut(mob, |horse| horse)
}

/// The flags byte of `DATA_ID_FLAGS`.
fn flags(horse: &HorseData) -> u8 {
    (if horse.tame.tame { FLAG_TAME } else { 0 })
        | (if horse.bred { FLAG_BRED } else { 0 })
        | (if horse.eating { FLAG_EATING } else { 0 })
        | (if horse.is_standing() {
            FLAG_STANDING
        } else {
            0
        })
        | (if horse.open_mouth { FLAG_OPEN_MOUTH } else { 0 })
}

/// Writes a horse's synched values into `data`: the flags byte and the packed variant
/// (defaults stay unset).
pub fn sync_data(type_id: i32, horse: &HorseData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_ID_FLAGS") {
        let flags = flags(horse);
        if flags == 0 {
            data.reset(slot);
        } else {
            data.set(slot, DataValue::Byte(flags));
        }
    }
    if let Some(slot) = index(type_id, "DATA_ID_TYPE_VARIANT") {
        match horse.variant {
            Some(variant) if variant != 0 => data.set(slot, DataValue::Int(variant)),
            _ => data.reset(slot),
        }
    }
}

/// Re-writes the synched values of the horse in `cx`.
fn refresh(cx: &mut MobCtx<'_>) {
    let type_id = cx.type_id();
    let Some(horse) = horse_of(cx.mob()).cloned() else {
        return;
    };
    sync_data(type_id, &horse, &mut cx.base_mut().data);
}

/// The legacy `SaddleItem` and `ArmorItem` keys of an old horse save, read into the equipment
/// slots the modern `equipment` compound left empty (the role of the datafixers
/// `EntityHorseSaddleFix`, `HorseBodyArmorItemFix` and `EquipmentFormatFix`).
pub fn convert_legacy_equipment(mob: &mut Mob, nbt: &Compound) {
    if abstract_horse::with_horse(mob, |_| ()).is_none() {
        return;
    }
    for (key, slot) in [
        ("SaddleItem", EquipmentSlot::Saddle),
        ("ArmorItem", EquipmentSlot::Body),
    ] {
        if !mob.mob.equipment.get(slot).is_empty() {
            continue;
        }
        let Some(stored) = nbt.compound(key) else {
            continue;
        };
        if let Ok(stack) = ItemStack::from_nbt(stored)
            && !stack.is_empty()
        {
            mob.mob.equipment.set(slot, stack);
        }
    }
}

/// `Animal.checkAnimalSpawnRules`: the block below is in `#minecraft:animals_spawnable_on`
/// and the position is bright enough (a trial spawner ignores the light).
pub fn check_spawn_rules(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    let spawner = matches!(
        reason,
        crate::hooks::SpawnReason::Spawner | crate::hooks::SpawnReason::TrialSpawner
    );
    let ground = crate::blocks::families::state::in_tag(
        world.state(below),
        "minecraft:animals_spawnable_on",
    );
    let light = matches!(reason, crate::hooks::SpawnReason::TrialSpawner)
        || crate::world::light::raw_brightness(world, pos, 0) > 8;
    (spawner || ground) && light
}

/// `Horse.mobInteract` (the donkey and mule reach it through `AbstractChestedHorse`'s copy,
/// the zombie horse through its own): a ridden horse passes to the `Animal` super the
/// dispatcher runs, a foal holding a golden dandelion passes there too, food goes to
/// `fedFood`, anything else on an untamed horse makes it mad, and the rest is
/// `AbstractHorse.mobInteract` ([`abstract_interact`]).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    // `Horse.mobInteract` tests `isVehicle` (carrying a rider), not `vehicle`.
    if !cx.base().passenger_ids.is_empty() {
        return InteractionResult::Pass;
    }
    let tamed = horse_of(cx.mob()).is_some_and(HorseData::is_tamed);
    let item = super::cow::hand_item(cx, player, hand);
    if cx.mob().is_baby() {
        // The zombie horse's copy has no golden-dandelion branch: its foal is fed or
        // made mad like any other item use. The check is `player.isHolding`, either
        // hand, not just the used one.
        let golden = cx
            .world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .is_some_and(|facts| {
                facts
                    .hands
                    .iter()
                    .any(|held| held.name() == "minecraft:golden_dandelion")
            });
        if golden && !matches!(cx.mob().species, Species::ZombieHorse(_)) {
            return InteractionResult::Pass;
        }
        if let Some(item) = item.filter(|item| *item != ItemId::AIR) {
            if abstract_horse::is_food(item) {
                return fed_food(cx, player, item);
            }
            if !tamed {
                make_mad(cx);
                return InteractionResult::Success(SwingSource::Server);
            }
        }
        return InteractionResult::Pass;
    }
    let sneaking = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .is_some_and(|facts| facts.sneaking);
    if tamed && sneaking {
        // The horse screen opens through the menu (the app's packet); the server side
        // answers success.
        return InteractionResult::Success(SwingSource::Server);
    }
    if let Some(item) = item.filter(|item| *item != ItemId::AIR) {
        if abstract_horse::is_food(item) {
            return fed_food(cx, player, item);
        }
        if !tamed {
            make_mad(cx);
            return InteractionResult::Success(SwingSource::Server);
        }
    }
    abstract_interact(cx, player, hand)
}

/// `AbstractHorse.mobInteract`: a vehicle (carrying a rider) or a baby passes to the
/// `Animal` super the dispatcher runs; a tamed horse opened on a sneak-use answers
/// success; a saddle or a body-slot item equips; anything else mounts the player.
pub fn abstract_interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    if !cx.base().passenger_ids.is_empty() || cx.mob().is_baby() {
        return InteractionResult::Pass;
    }
    let sneaking = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .is_some_and(|facts| facts.sneaking);
    let tamed = horse_of(cx.mob()).is_some_and(HorseData::is_tamed);
    if tamed && sneaking {
        return InteractionResult::Success(SwingSource::Server);
    }
    if let Some(item) = super::cow::hand_item(cx, player, hand).filter(|item| *item != ItemId::AIR)
    {
        if item.name() == "minecraft:saddle" && super::super::saddle::equip_saddle(cx) {
            return InteractionResult::Success(SwingSource::Client);
        }
        if equippable_in_body(item) && cx.mob().mob.equipment.get(EquipmentSlot::Body).is_empty() {
            let armor = ItemStack::of(item, 1);
            let equipment = &mut cx.mob_mut().mob.equipment;
            let old = equipment.set(EquipmentSlot::Body, armor.clone());
            let wearer = EntityRef::Stored(cx.id);
            post_equip_event(&mut *cx.world, wearer, EquipmentSlot::Body, &old, &armor);
            return InteractionResult::Success(SwingSource::Client);
        }
    }
    do_player_ride(cx, player);
    InteractionResult::Success(SwingSource::Client)
}

/// `doPlayerRide`: the player mounts the horse, facing its rotation.
fn do_player_ride(cx: &mut MobCtx<'_>, player: i32) {
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        horse.eating = false;
        horse.stand_counter = 0;
    }
    if cx.base().vehicle.is_none() {
        crate::entity::mount::mount_player(cx.world, cx.players, player, cx.id);
    }
    refresh(cx);
}

/// `makeMad`: rear up and play the angry sound.
fn make_mad(cx: &mut MobCtx<'_>) {
    // Vanilla: only a horse that is not already rearing.
    if horse_of(cx.mob()).is_some_and(HorseData::is_standing) {
        return;
    }
    stand_if_possible(cx);
    if let Some(sound) = super::super::sounds::sound_id(angry_sound(cx.mob())) {
        let volume = super::super::living::sound_volume(cx.type_id());
        let pitch = super::super::sounds::voice_pitch(cx);
        cx.sound(sound, volume, pitch);
    }
}

/// `fedFood`: eats the item (the caller consumes it when the result consumes the action).
/// An uneaten item answers the no-super `Pass` vanilla's server side returns: the
/// official chain returns `fedFood`'s result directly, so the shared `Animal` path
/// never runs (wheat does not breed the horse), but the caller still sees a plain
/// `Pass` and the item's own use goes on.
fn fed_food(cx: &mut MobCtx<'_>, player: i32, item: ItemId) -> InteractionResult {
    if handle_eating(cx, player, item) {
        InteractionResult::Success(SwingSource::Server)
    } else {
        InteractionResult::PassNoSuper
    }
}

/// `handleEating`: a golden carrot or apple puts a tamed adult in love (that alone uses
/// the item), then heal, age a foal up and raise the temper; `true` when the item was
/// used, with the eat sound and the `eat` event last.
fn handle_eating(cx: &mut MobCtx<'_>, player: i32, item: ItemId) -> bool {
    let Some((heal, age_up, temper)) = abstract_horse::food_values(item) else {
        return false;
    };
    let mut used = false;
    let tamed = horse_of(cx.mob()).is_some_and(HorseData::is_tamed);
    if matches!(
        item.name(),
        "minecraft:golden_carrot" | "minecraft:golden_apple" | "minecraft:enchanted_golden_apple"
    ) {
        let age = super::super::breeding::age(cx.mob());
        let in_love = super::super::breeding::is_in_love(cx.mob());
        if tamed && age == 0 && !in_love {
            super::super::breeding::set_in_love(cx, Some(player));
            used = true;
        }
    }
    let health = cx.mob().living.health;
    let max = cx.mob().living.max_health();
    if health < max && heal > 0.0 {
        let id = cx.id;
        super::super::living::with_living(cx.world, id, |state, ctx| {
            crate::living::damage::heal(state, ctx, heal);
        });
        used = true;
    }
    let baby = cx.mob().is_baby();
    if baby && age_up > 0 && cx.mob().mob.ageable.is_some_and(|a| !a.age_locked) {
        super::super::breeding::age_up(cx, age_up, false);
        used = true;
    }
    let current = horse_of(cx.mob()).map_or(0, |h| h.temper);
    if temper > 0
        && (used || !tamed)
        && current < abstract_horse::MAX_TEMPER
        && let Some(horse) = horse_of_mut(cx.mob_mut())
    {
        horse.modify_temper(temper);
        used = true;
    }
    if used {
        eating(cx);
        cx.game_event(GameEvent::EAT);
    }
    used
}

/// `eating()`: open the mouth, then (unless silent) play the kind's eat sound at volume 1
/// with a pitch of two draws; a kind without an eating sound plays nothing and draws
/// nothing.
fn eating(cx: &mut MobCtx<'_>) {
    open_mouth(cx);
    if cx.base().silent {
        return;
    }
    let Some(sound) = eat_sound(cx.mob()).and_then(super::super::sounds::sound_id) else {
        return;
    };
    let jitter = cx.e().next_float() - cx.e().next_float();
    cx.sound(sound, 1.0, 1.0 + jitter * 0.2);
}

/// `openMouth`: the mouth counter and the synched open-mouth flag (server side).
fn open_mouth(cx: &mut MobCtx<'_>) {
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        horse.mouth_counter = 1;
        horse.open_mouth = true;
    }
    refresh(cx);
}

/// `standIfPossible`: rear for 20 ticks.
pub fn stand_if_possible(cx: &mut MobCtx<'_>) {
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        horse.eating = false;
        horse.stand_counter = 20;
    }
    refresh(cx);
}

/// `Horse.canMate` and `Donkey.canMate`'s own part: both parents must be able to parent
/// ([`abstract_horse::can_parent`]); the species pair and the love are the shared checks.
pub fn can_mate(cx: &MobCtx<'_>, partner: i32) -> bool {
    if partner == cx.id {
        return false;
    }
    let own = abstract_horse::can_parent(
        cx.mob(),
        cx.base().vehicle.is_some(),
        !cx.base().passenger_ids.is_empty(),
    );
    let Some(entity) = cx.world.context_ref().entities.get(partner) else {
        return false;
    };
    let crate::entity::EntityKind::Mob(other) = &entity.kind else {
        return false;
    };
    own && abstract_horse::can_parent(
        other,
        entity.base.vehicle.is_some(),
        !entity.base.passenger_ids.is_empty(),
    )
}

/// `Saddleable.isSaddleable`'s kind part: a tamed horse.
pub fn can_use_saddle(mob: &Mob) -> bool {
    horse_of(mob).is_some_and(HorseData::is_tamed)
}

/// `PlayerRideableJumping.canJump`: saddled.
pub fn can_jump(mob: &Mob) -> bool {
    super::super::saddle::is_saddled(mob)
}

/// `onPlayerJump(jumpAmount)`: charge the jump bar and stand the horse.
pub fn on_player_jump(cx: &mut MobCtx<'_>, power: i32) {
    if !super::super::saddle::is_saddled(cx.mob()) {
        return;
    }
    // A negative charge is refused (no jump), anything else stands the horse.
    let allow = power >= 0;
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        horse.allow_stand_sliding = allow;
        horse.player_jump_pending_scale = jump_pending_scale(power.max(0));
    }
    if allow {
        stand_if_possible(cx);
    } else {
        refresh(cx);
    }
}

/// `handleStartJump(jumpScale)`: rear and play the jump sound (`playJumpSound`:
/// volume 0.4, pitch 1.0). The donkey and the mule have their own jump sound; the
/// skeleton horse has its water jump sound in water and the horse's otherwise; the
/// horse and the zombie horse use the horse's.
pub fn handle_start_jump(cx: &mut MobCtx<'_>, scale: f32) {
    let _ = scale;
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        horse.allow_stand_sliding = true;
    }
    stand_if_possible(cx);
    let name = match cx.mob().species {
        Species::Donkey(_) => "minecraft:entity.donkey.jump",
        Species::Mule(_) => "minecraft:entity.mule.jump",
        Species::SkeletonHorse(_) if cx.base().physics.in_water => {
            "minecraft:entity.skeleton_horse.jump_water"
        }
        _ => "minecraft:entity.horse.jump",
    };
    if let Some(sound) = super::super::sounds::sound_id(name) {
        cx.sound(sound, 0.4, 1.0);
    }
}

/// `handleStopJump`: nothing.
pub fn handle_stop_jump(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `getRiddenInput`: the rider's keys, halved sideways and quartered backwards; nothing while
/// standing on the ground without a pending jump, and nothing without a saddle (the
/// controlling-passenger gate of the saddle is applied here, as `getControllingPassenger`
/// does in vanilla).
pub fn ridden_input(mob: &Mob, input: crate::entity::riding::RideInput) -> Vec3 {
    if !super::super::saddle::is_saddled(mob) {
        return Vec3::ZERO;
    }
    let standing = horse_of(mob).is_some_and(|h| {
        h.on_ground
            && h.is_standing()
            && !h.allow_stand_sliding
            && h.player_jump_pending_scale == 0.0
    });
    if standing {
        return Vec3::ZERO;
    }
    let sideways = f64::from(input.xxa() * 0.5);
    let mut forward = input.zza();
    if forward <= 0.0 {
        forward *= 0.25;
    }
    Vec3::new(sideways, 0.0, f64::from(forward))
}

/// `getRiddenSpeed`: the movement speed attribute (0 without a saddle, so an unsaddled
/// horse is not steered).
pub fn ridden_speed(mob: &Mob) -> f32 {
    if !super::super::saddle::is_saddled(mob) {
        return 0.0;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    {
        mob.living.attributes.value("minecraft:movement_speed") as f32
    }
}

/// `tickRidden(controller, riddenInput)`: the look turns the horse and a charged jump
/// launches on the ground. The taming ride is `RunAroundLikeCrazyGoal`'s, not this method's.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
    let (yaw, pitch) = cx
        .players
        .living(rider)
        .map_or((0.0, 0.0), |living| (living.yaw, living.pitch));
    // `getRiddenRotation(controller)`: half the look pitch, the look yaw.
    let rotation = (yaw, pitch * 0.5);
    {
        let base = cx.base_mut();
        base.yaw = rotation.0;
        base.pitch = rotation.1;
    }
    let mob = cx.mob_mut();
    mob.mob.body.head_yaw = rotation.0;
    mob.mob.body.body_yaw = rotation.0;
    mob.mob.body.old_head_yaw = rotation.0;
    mob.mob.body.old_body_yaw = rotation.0;
    let on_ground = cx.base().on_ground;
    // 26.4's server branch (`AbstractHorse.tickRidden`): the rider's last client input
    // resets the gallop counter (not forward, or backward). 26.3's reset runs only on the
    // authoritative side, which is the rider's client, never the server.
    let client_reset = plank_data::game_data::current() == plank_data::GameVersion::V26_4 && {
        let ride = cx.players.ride_input(rider);
        !ride.forward || ride.backward
    };
    let mut jump = None;
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        if client_reset {
            horse.gallop_sound_counter = 0;
        }
        if on_ground {
            if horse.player_jump_pending_scale > 0.0 {
                jump = Some(horse.player_jump_pending_scale);
            }
            horse.player_jump_pending_scale = 0.0;
        }
    }
    if let Some(scale) = jump {
        execute_riders_jump(cx, scale, input);
    }
}

/// `AbstractHorse.playStepSound` (and `Llama`'s override): the step sound of the stored
/// horse-family entity `id` stepping on `block_state` at `block_pos`, at the entity's
/// position. A ridden horse that can gallop counts its gallop steps (wood steps while the
/// counter warms up, the gallop sound every third step past five, silent between); a llama
/// always steps with `entity.llama.step` at 0.15/1.0. Silent entities play nothing (the
/// counter still runs).
pub fn play_step_sound(
    world: &mut dyn BlockWorld,
    id: i32,
    block_pos: plank_types::BlockPos,
    block_state: u16,
) {
    use crate::entity::EntityKind;
    use crate::entity::events::EntityEvent;

    let (pos, silent, source, baby, vehicle, can_gallop, is_llama) = {
        let Some(entity) = world.context_ref().entities.get(id) else {
            return;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return;
        };
        let is_llama = matches!(mob.species, Species::Llama(_) | Species::TraderLlama(_));
        if abstract_horse::with_horse(mob, |_| ()).is_none() {
            return;
        }
        let can_gallop = abstract_horse::with_horse(mob, |h| h.can_gallop).unwrap_or(false);
        (
            entity.base.pos,
            entity.base.silent,
            mob.sound_source(),
            mob.is_baby(),
            !entity.base.passenger_ids.is_empty(),
            can_gallop,
            is_llama,
        )
    };
    let push = |world: &mut dyn BlockWorld, name: &str, volume: f32, pitch: f32| {
        if silent {
            return;
        }
        if let Some(sound) = crate::blocks::sign::sound_id(name) {
            world.context().events.entities.push(EntityEvent::Sound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except: None,
            });
        }
    };
    if is_llama {
        push(world, "minecraft:entity.llama.step", 0.15, 1.0);
        return;
    }
    let step_physics = plank_data::physics::state;
    if step_physics(block_state).is_some_and(|p| p.fluid != plank_data::physics::Fluid::Empty) {
        return;
    }
    let above = world.state(plank_types::BlockPos::new(
        block_pos.x,
        block_pos.y + 1,
        block_pos.z,
    ));
    let step_state =
        if plank_data::blocks::block_of_state(above).is_some_and(|b| b.name == "minecraft:snow") {
            above
        } else {
            block_state
        };
    let Some(step) = step_physics(step_state).map(plank_data::physics::StatePhysics::sound_type)
    else {
        return;
    };
    let (volume, pitch) = (step.volume * 0.15, step.pitch);
    // 26.3's wooden sound types; 26.4's `#sounds_wooden` block sound sets name the same five.
    let wooden = matches!(
        step.name,
        "wood" | "nether_wood" | "stem" | "cherry_wood" | "bamboo_wood"
    );
    if vehicle && can_gallop {
        let mut gallop = false;
        let mut warm_up = false;
        if let Some(entity) = world.context().entities.get_mut(id)
            && let EntityKind::Mob(mob) = &mut entity.kind
            && let Some(horse) = abstract_horse::with_horse_mut(mob, |h| {
                h.gallop_sound_counter += 1;
                h.gallop_sound_counter
            })
        {
            gallop = horse > 5 && horse % 3 == 0;
            warm_up = horse <= 5;
        }
        if gallop {
            push(world, "minecraft:entity.horse.gallop", volume, pitch);
        } else if warm_up {
            push(world, "minecraft:entity.horse.step_wood", volume, pitch);
        }
    } else if wooden {
        push(world, "minecraft:entity.horse.step_wood", volume, pitch);
    } else if baby {
        push(world, "minecraft:entity.horse.step_baby", volume, pitch);
    } else {
        push(world, "minecraft:entity.horse.step", volume, pitch);
    }
}

/// `executeRidersJump(amount, input)`: the jump impulse from the jump strength and the block
/// factor, plus a forward push when the input is forward.
fn execute_riders_jump(cx: &mut MobCtx<'_>, amount: f32, input: Vec3) {
    use crate::living::travel;
    let factor =
        travel::block_jump_factor(cx.world.as_dyn(), cx.base().pos, &cx.base().bounding_box());
    let boost = plank_data::effects::mob_effect_id("minecraft:jump_boost")
        .and_then(|id| cx.mob().living.effects.amplifier(u32::from(id)));
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let strength = cx.attribute("minecraft:jump_strength") as f32;
    let impulse = strength * amount * factor
        + boost.map_or(0.0, |amplifier| {
            #[allow(clippy::cast_precision_loss, reason = "small amplifier")]
            {
                0.1 * (amplifier as f32 + 1.0)
            }
        });
    let motion = cx.base().motion;
    let mut next = Vec3::new(motion.x, f64::from(impulse), motion.z);
    if input.z > 0.0 {
        let radians = f64::from(cx.base().yaw) * (std::f64::consts::PI / 180.0);
        let sin = crate::interaction::place_context::mth_sin(radians);
        let cos = crate::interaction::place_context::mth_cos(radians);
        next.x += f64::from(-0.4_f32 * sin * amount);
        next.z += f64::from(0.4_f32 * cos * amount);
    }
    let base = cx.base_mut();
    base.motion = next;
    base.needs_sync = true;
}

/// `tameWithName(player)`: the owner, the tamed flag, event 7.
pub fn tame_with_name(cx: &mut MobCtx<'_>, player: i32) {
    let uuid = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .map(|facts| facts.uuid);
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        horse.tame.set_owner(uuid);
        horse.tame.tame = true;
    }
    let fact = super::super::tame::fact_of_cx(cx);
    cx.world.context().award.tamed_animal(player, &fact);
    cx.entity_event(7);
    refresh(cx);
}

/// `AbstractHorse.aiStep` before the living step: the tail roll (`nextInt(200)`).
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    if horse_of(cx.mob()).is_none() {
        return;
    }
    let on_ground = cx.base().on_ground;
    let rolled = cx.e().next_int(200) == 0;
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        horse.on_ground = on_ground;
        if rolled {
            horse.tail_counter = 1;
        }
    }
}

/// `AbstractHorse.aiStep` after the living step (alive only): the heal roll and the grass
/// eating, then the eating counter.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if horse_of(cx.mob()).is_none() || !cx.entity().is_some_and(|e| e.base.is_alive()) {
        return;
    }
    let death_time = cx.mob().living.death_time;
    if cx.e().next_int(900) == 0 && death_time == 0 {
        let id = cx.id;
        super::super::living::with_living(cx.world, id, |state, ctx| {
            crate::living::damage::heal(state, ctx, 1.0);
        });
    }
    let eating = horse_of(cx.mob()).is_some_and(|horse| horse.eating);
    let carried = !cx.base().passenger_ids.is_empty();
    if !eating && !carried && cx.e().next_int(300) == 0 {
        let feet = cx.base().block_pos();
        let below = plank_types::BlockPos::new(feet.x, feet.y - 1, feet.z);
        let grass = plank_data::blocks::block_of_state(cx.world.state(below))
            .is_some_and(|block| block.name == "minecraft:grass_block");
        if grass && let Some(horse) = horse_of_mut(cx.mob_mut()) {
            horse.eating = true;
        }
    }
    let mut changed = false;
    if let Some(horse) = horse_of_mut(cx.mob_mut())
        && horse.eating
    {
        horse.eating_counter += 1;
        if horse.eating_counter > 50 {
            horse.eating_counter = 0;
            horse.eating = false;
        }
        changed = true;
    }
    if changed || eating {
        refresh(cx);
    }
}

/// `AbstractHorse.tick` after the living tick: the mouth, standing, tail and sprint counters,
/// then the eating, standing and mouth animations.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    if horse_of(cx.mob()).is_none() {
        return;
    }
    let mut changed = false;
    if let Some(horse) = horse_of_mut(cx.mob_mut()) {
        if horse.mouth_counter > 0 {
            horse.mouth_counter += 1;
            if horse.mouth_counter > 30 {
                horse.mouth_counter = 0;
                horse.open_mouth = false;
                changed = true;
            }
        }
        if horse.stand_counter > 0 {
            horse.stand_counter -= 1;
            if horse.stand_counter == 0 {
                changed = true;
            }
        }
        if horse.tail_counter > 0 {
            horse.tail_counter += 1;
            if horse.tail_counter > 8 {
                horse.tail_counter = 0;
            }
        }
        // `sprintCounter` was removed in 26.4; 26.3 counts it up to 300 and resets.
        if plank_data::game_data::current() != plank_data::GameVersion::V26_4
            && horse.sprint_counter > 0
        {
            horse.sprint_counter += 1;
            if horse.sprint_counter > 300 {
                horse.sprint_counter = 0;
            }
        }
        horse.eat_anim_o = horse.eat_anim;
        if horse.eating {
            horse.eat_anim += (1.0 - horse.eat_anim) * 0.4 + 0.05;
            horse.eat_anim = horse.eat_anim.min(1.0);
        } else {
            horse.eat_anim += (0.0 - horse.eat_anim) * 0.4 - 0.05;
            horse.eat_anim = horse.eat_anim.max(0.0);
        }
        horse.stand_anim_o = horse.stand_anim;
        if horse.is_standing() {
            horse.eat_anim = 0.0;
            horse.eat_anim_o = 0.0;
            horse.stand_anim += (1.0 - horse.stand_anim) * 0.4 + 0.05;
            horse.stand_anim = horse.stand_anim.min(1.0);
        } else {
            horse.allow_stand_sliding = false;
            horse.stand_anim += (0.8 * horse.stand_anim * horse.stand_anim * horse.stand_anim
                - horse.stand_anim)
                * 0.6
                - 0.05;
            horse.stand_anim = horse.stand_anim.max(0.0);
        }
        horse.mouth_anim_o = horse.mouth_anim;
        if horse.open_mouth {
            horse.mouth_anim += (1.0 - horse.mouth_anim) * 0.7 + 0.05;
            horse.mouth_anim = horse.mouth_anim.min(1.0);
        } else {
            horse.mouth_anim += (0.0 - horse.mouth_anim) * 0.7 - 0.05;
            horse.mouth_anim = horse.mouth_anim.max(0.0);
        }
    }
    if changed {
        refresh(cx);
    }
}

/// `HurtServer`'s horse part: a hurt horse may rear (`random.nextInt(3) == 0`).
pub fn after_hurt(cx: &mut MobCtx<'_>) {
    if cx.e().next_int(3) == 0 {
        stand_if_possible(cx);
    }
}

/// `getBreedOffspring`: a horse or a donkey partner. A donkey makes a mule; a horse makes a
/// foal whose variant and markings come from either parent or the whole set (9 and 5 draws),
/// then the three offspring attributes. The parent random's draws run before the child's
/// constructor (vanilla's child has its own random; Plank's shares `E`).
pub fn get_breed_offspring(
    cx: &mut MobCtx<'_>,
    partner: i32,
) -> super::super::breeding::BreedOffspring {
    use super::super::breeding::BreedOffspring;
    let partner_species = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
    {
        Some(crate::entity::EntityKind::Mob(mob)) => mob.species.clone(),
        _ => return BreedOffspring::Generic,
    };
    let pos = cx.base().pos;
    let type_id = cx.type_id();
    match partner_species {
        Species::Donkey(_) => {
            let Some(mule) = crate::entity::types::type_id("minecraft:mule") else {
                return BreedOffspring::Generic;
            };
            let attributes = offspring_attributes(cx, partner);
            let mut child = super::super::spawn::create(cx.world, mule, pos);
            apply_offspring_attributes(&mut child, &attributes);
            BreedOffspring::Child(Box::new(child))
        }
        Species::Horse(_) => {
            let own = horse_of(cx.mob()).and_then(|h| h.variant).unwrap_or(0);
            let theirs = match &partner_species {
                Species::Horse(data) => data.variant.unwrap_or(0),
                _ => 0,
            };
            let select_skin = cx.e().next_int(9);
            let colour = if select_skin < 4 {
                variant_colour(own)
            } else if select_skin < 8 {
                variant_colour(theirs)
            } else {
                cx.e().next_int(i32::try_from(VARIANTS).unwrap_or(7))
            };
            let select_marking = cx.e().next_int(5);
            let markings = if select_marking < 2 {
                variant_markings(own)
            } else if select_marking < 4 {
                variant_markings(theirs)
            } else {
                cx.e().next_int(i32::try_from(MARKINGS).unwrap_or(5))
            };
            let attributes = offspring_attributes(cx, partner);
            let mut child = super::super::spawn::create(cx.world, type_id, pos);
            if let crate::entity::EntityKind::Mob(mob) = &mut child.kind
                && let Species::Horse(data) = &mut mob.species
            {
                data.variant = Some(packed_variant(colour, markings));
            }
            apply_offspring_attributes(&mut child, &attributes);
            BreedOffspring::Child(Box::new(child))
        }
        _ => BreedOffspring::Generic,
    }
}

/// The three mixed attributes, in `setOffspringAttributes`'s order (health, jump, speed).
pub(crate) type OffspringAttributes = [(&'static str, f64); 3];

/// `setOffspringAttributes`: the three attributes mixed from both parents' base values.
pub(crate) fn offspring_attributes(cx: &mut MobCtx<'_>, partner: i32) -> OffspringAttributes {
    let own = cx.mob().living.attributes.clone();
    let theirs = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
    {
        Some(crate::entity::EntityKind::Mob(mob)) => mob.living.attributes.clone(),
        _ => AttributeMap::default(),
    };
    let ranges = [
        (
            abstract_horse::names::MAX_HEALTH,
            abstract_horse::MIN_HEALTH,
            abstract_horse::MAX_HEALTH,
        ),
        (
            abstract_horse::names::JUMP_STRENGTH,
            abstract_horse::MIN_JUMP_STRENGTH,
            abstract_horse::MAX_JUMP_STRENGTH,
        ),
        (
            abstract_horse::names::MOVEMENT_SPEED,
            abstract_horse::MIN_MOVEMENT_SPEED,
            abstract_horse::MAX_MOVEMENT_SPEED,
        ),
    ];
    let mut out: OffspringAttributes = [("", 0.0); 3];
    for (slot, (name, min, max)) in out.iter_mut().zip(ranges) {
        let a = own.base(name);
        let b = theirs.base(name);
        let value =
            abstract_horse::create_offspring_attribute(a, b, min, max, || cx.e().next_double());
        *slot = (name, value);
    }
    out
}

/// Writes the mixed attributes onto the child.
pub(crate) fn apply_offspring_attributes(
    child: &mut crate::entity::Entity,
    attributes: &OffspringAttributes,
) {
    let crate::entity::EntityKind::Mob(child_mob) = &mut child.kind else {
        return;
    };
    for (name, value) in attributes {
        child_mob.living.attributes.set_base(name, *value);
    }
}

/// The mob's sound events: the adult or baby horse set.
pub fn sounds(mob: &Mob) -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    let baby = mob.is_baby();
    let prefix = if baby {
        "minecraft:entity.baby_horse"
    } else {
        "minecraft:entity.horse"
    };
    MobSoundSet {
        ambient: sound_id(&format!("{prefix}.ambient")),
        hurt: sound_id(&format!("{prefix}.hurt")),
        death: sound_id(&format!("{prefix}.death")),
        step: sound_id(&format!("{prefix}.step")),
    }
}

/// `getAngrySound` of the horse.
fn angry_sound(mob: &Mob) -> &'static str {
    if mob.is_baby() {
        "minecraft:entity.baby_horse.angry"
    } else {
        "minecraft:entity.horse.angry"
    }
}

/// `getEatingSound`: the plain horse's adult or baby sound, the donkey's, mule's and
/// zombie horse's own (at any age), and none for the skeleton horse.
fn eat_sound(mob: &Mob) -> Option<&'static str> {
    match &mob.species {
        Species::Horse(_) if mob.is_baby() => Some("minecraft:entity.baby_horse.eat"),
        Species::Horse(_) => Some("minecraft:entity.horse.eat"),
        Species::Donkey(_) => Some("minecraft:entity.donkey.eat"),
        Species::Mule(_) => Some("minecraft:entity.mule.eat"),
        Species::ZombieHorse(_) => Some("minecraft:entity.zombie_horse.eat"),
        _ => None,
    }
}

/// The mount screen's menu for any mount: the saddle and body armour slots over `columns`
/// chest columns (the caller lends the mount's inventory for those).
pub fn mount_menu(mob: &Mob, container_id: i32, inventory_columns: usize) -> crate::menu::Menu {
    let mut menu = crate::menu::horse::new_menu(container_id, inventory_columns);
    let equipment = &mob.mob.equipment;
    menu.local[crate::menu::horse::SLOT_SADDLE] =
        plank_items::ItemSlot::from_stack(equipment.get(EquipmentSlot::Saddle).clone());
    menu.local[crate::menu::horse::SLOT_BODY_ARMOR] =
        plank_items::ItemSlot::from_stack(equipment.get(EquipmentSlot::Body).clone());
    menu
}

/// The horse screen's menu: the saddle and body armour of the mob in the menu's local slots
/// (the app writes them back after each operation) over the chest columns of a chested horse
/// (0 for the plain horse, whose inventory is empty). The caller lends the mob's inventory as
/// the menu's external storage and sends the mount screen packet.
pub fn horse_menu(cx: &MobCtx<'_>, container_id: i32) -> Option<crate::menu::Menu> {
    horse_of(cx.mob())?;
    Some(mount_menu(cx.mob(), container_id, mount_columns(cx.mob())))
}

/// The mount screen's chest columns (`getInventoryColumns`): a chested donkey's or mule's
/// five, a llama's strength when it wears a chest, none otherwise.
pub fn mount_columns(mob: &Mob) -> usize {
    if let Some(chest) = super::abstract_chested_horse::chest_of(mob) {
        return chest.columns();
    }
    let data = match &mob.species {
        Species::Llama(data) => Some(data),
        Species::TraderLlama(data) => Some(&data.llama),
        _ => None,
    };
    data.map_or(0, |data| {
        usize::try_from(data.inventory_columns().max(0)).unwrap_or(0)
    })
}

/// The first chest slot of a mount's inventory: a llama's chest is the whole inventory; the
/// horse family keeps its saddle and armour in front.
pub fn chest_start(mob: &Mob) -> usize {
    match &mob.species {
        Species::Llama(_) | Species::TraderLlama(_) => 0,
        _ => super::super::inventory::CHEST_START,
    }
}

/// The `columns * 3` chest slots the mount screen shows, read from the mount's inventory.
pub fn read_chest(mob: &Mob, columns: usize) -> Vec<plank_items::ItemSlot> {
    let start = chest_start(mob);
    abstract_horse::with_horse(mob, |horse| {
        horse
            .inventory
            .slots()
            .iter()
            .skip(start)
            .take(columns * 3)
            .cloned()
            .collect()
    })
    .unwrap_or_default()
}

/// Writes the mount screen's chest slots back into the mount's inventory.
pub fn write_chest(mob: &mut Mob, columns: usize, slots: &[plank_items::ItemSlot]) {
    let start = chest_start(mob);
    let _ = abstract_horse::with_horse_mut(mob, |horse| {
        for (index, slot) in slots.iter().take(columns * 3).enumerate() {
            if horse.inventory.get(start + index) != slot {
                horse.inventory.set(start + index, slot.clone());
            }
        }
    });
}

/// Whether a player may open `mob`'s mount screen (`HasCustomInventoryScreen`): an adult,
/// tamed horse-family mob or an adult camel (always tamed).
pub fn opens_mount_screen(mob: &Mob) -> bool {
    if mob.is_baby() {
        return false;
    }
    match &mob.species {
        Species::Camel(_) | Species::CamelHusk(_) => true,
        // M11d NT: a tame nautilus opens its mount screen (saddle and armour).
        Species::Nautilus(_) | Species::ZombieNautilus(_) => mob
            .species
            .nautilus_base()
            .is_some_and(super::abstract_nautilus::NautilusBase::is_tame),
        _ => abstract_horse::with_horse(mob, HorseData::is_tamed).unwrap_or(false),
    }
}

/// Whether `item` equips in the body slot of a horse-family mount.
fn equippable_in_body(item: ItemId) -> bool {
    crate::menu::slot::is_equippable_in_mount(&ItemStack::of(item, 1), EquipmentSlot::Body)
}

#[cfg(test)]
mod tests;

pub mod goals;
