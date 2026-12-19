//! `minecraft:llama` (M11d LL): the `AbstractChestedHorse` data, its strength, variant and
//! caravan, its spit, its chest and carpet, its taming and its offspring genetics.
//!
//! **Saved keys** ([`LlamaData`]): the `AbstractHorse` keys through [`HorseData`]
//! (`EatingHaystack`, `Bred`, `Temper`, `Tame`, `Owner`), `ChestedHorse` and `Items` when the
//! chest is on, `Variant` (the legacy integer codec, 0..3) and `Strength` (clamped 1..5).
//!
//! **Strength and variant** (`finalizeSpawn`): a strength draw (`nextFloat() < 0.04` allows 5,
//! otherwise at most 3, then `1 + nextInt(max)`), then the herd's variant or a `nextInt(4)`,
//! then the chested horse's single attribute draw (`max_health` only) and the ageable and mob
//! parts. The herd variant is kept in the spawn group's horse slot (a llama herd never
//! shares a group with a horse).
//!
//! **Synched data**: `DATA_ID_CHEST`, the horse flags, `DATA_STRENGTH_ID` and
//! `DATA_VARIANT_ID`.
//!
//! **Interaction**: llama food (wheat, hay block) heals, grows a foal and raises the temper;
//! a chest equips on a tamed adult; a carpet equips in the body slot (its dye colour is the
//! stack's, with the `entity.llama.swag` equip sound); an untamed llama rears away from a
//! non-food use; otherwise the player mounts it.
//!
//! **Ridden jump**: a llama inherits the abstract horse's jump path (the charge, the horse
//! jump sound at 0.4/1.0, the grounded launch) and its saddle gate on the controlling
//! passenger, but it cannot rear, so a jump start never stands it. In normal play it
//! wears no saddle, so a rider cannot steer it and the jump bar never appears.
//!
//! **Caravan** ([`caravan`]): a leashed llama heads a chain, free llamas join the tail and
//! follow the head.
//!
//! **Goals** ([`goals`]): the hurt-by goal that stops after a spit, the wolf target at a
//! quarter of the follow range, and the trader llama's defender of its wandering trader.
//!
//! **Spit** ([`perform_ranged_attack`]): the `minecraft:llama_spit` projectile shot at the
//! target with uncertainty 10, the spit sound and `didSpit`.
//!
//! **Offspring**: the mixed attributes, the strength `nextInt(max(parents)) + 1` with a 3 %
//! bonus and one parent's variant, drawn before the child constructor (the shared `E`).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::inventory::MobInventory;
use super::super::spawn::{AgeableGroup, Finalize, HorseGroup, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::abstract_chested_horse::ChestData;
use super::abstract_horse::{self, HorseData};
use crate::attribute::map::AttributeMap;
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, PanicGoal, TemptGoal};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::ranged::RangedAttackGoal;
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::interaction::place_context::{Hand, mth_cos, mth_sin};
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;

/// `Llama.MAX_STRENGTH`.
pub const MAX_STRENGTH: i32 = 5;
/// `Llama.Variant` ids: creamy, white, brown, gray.
pub const VARIANTS: i32 = 4;

/// `Llama`'s fields: the horse base, the chest, the strength and variant, and the caravan
/// links (not saved).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LlamaData {
    /// `AbstractHorse`'s fields.
    pub horse: HorseData,
    /// `AbstractChestedHorse`'s chest data (HC's shared `ChestData`).
    pub chest: ChestData,
    /// Whether a chest is equipped (`ChestedHorse`); the slots are the horse inventory.
    pub chested: bool,
    /// `DATA_STRENGTH_ID`: 1..5 (0 until finalized).
    pub strength: i32,
    /// `DATA_VARIANT_ID`: 0..3.
    pub variant: i32,
    /// `didSpit`: set by a spit; the hurt-by goal stops on it.
    pub did_spit: bool,
    /// `caravanHead`: the entity id of the llama this one follows (not saved).
    pub caravan_head: Option<i32>,
    /// `caravanTail`: the entity id of the llama following this one (not saved).
    pub caravan_tail: Option<i32>,
}

impl LlamaData {
    /// `Llama.readAdditionalSaveData`: the strength first (default 0 clamps to 1), then the
    /// horse keys and the chest items, then the variant.
    pub fn load(&mut self, nbt: &Compound) {
        self.set_strength(nbt.int("Strength").unwrap_or(0));
        self.horse.load(nbt);
        self.chested = nbt.boolean("ChestedHorse").unwrap_or(false);
        if self.chested {
            let (inventory, _) = MobInventory::decode(nbt, self.inventory_size());
            self.horse.inventory = inventory;
        }
        self.set_variant(nbt.int("Variant").unwrap_or(0));
    }

    /// `Llama.addAdditionalSaveData`: the horse keys, the chest and its items, then `Variant`
    /// and `Strength`.
    pub fn save(&self, out: &mut Compound) {
        self.horse.save(out);
        out.insert("ChestedHorse", self.chested);
        if self.chested {
            let _ = self.horse.inventory.save(out, false);
        }
        out.insert("Variant", self.variant);
        out.insert("Strength", self.strength);
    }

    /// `setStrength`: clamped to 1..=5.
    pub fn set_strength(&mut self, strength: i32) {
        self.strength = strength.clamp(1, MAX_STRENGTH);
    }

    /// `setRandomStrength`: `nextFloat() < 0.04` allows the fifth point.
    pub fn set_random_strength(&mut self, random: &mut dyn RandomSource) {
        let max = if random.next_float() < 0.04 { 5 } else { 3 };
        self.set_strength(1 + random.next_int_bounded(max));
    }

    /// `getStrength`.
    pub const fn strength(&self) -> i32 {
        self.strength
    }

    /// `setVariant`: clamped to the four ids (`ByIdMap` clamps out of range).
    pub fn set_variant(&mut self, variant: i32) {
        self.variant = variant.clamp(0, VARIANTS - 1);
    }

    /// `getVariant`.
    pub const fn variant(&self) -> i32 {
        self.variant
    }

    /// `getInventoryColumns`: the strength when chester, else 0.
    pub const fn inventory_columns(&self) -> i32 {
        if self.chested { self.strength } else { 0 }
    }

    /// `getInventorySize`: three rows per column.
    pub fn inventory_size(&self) -> usize {
        usize::try_from(self.inventory_columns().max(0)).unwrap_or(0) * 3
    }

    /// `createInventory`: a fresh chest inventory of the current size.
    pub fn create_inventory(&mut self) {
        self.horse.inventory = MobInventory::new(self.inventory_size());
    }

    /// `leaveCaravan`: the head loses its tail.
    pub fn leave_caravan(&mut self) {
        if self.caravan_head.is_some() {
            // The head's tail pointer is cleared by `caravan::leave` in the world.
        }
        self.caravan_head = None;
    }

    /// `inCaravan`.
    pub const fn in_caravan(&self) -> bool {
        self.caravan_head.is_some()
    }

    /// `hasCaravanTail`.
    pub const fn has_caravan_tail(&self) -> bool {
        self.caravan_tail.is_some()
    }

    /// `getCaravanHead`.
    pub const fn caravan_head(&self) -> Option<i32> {
        self.caravan_head
    }
}

/// The llama data of `mob`: the llama's own or the trader llama's inner one.
pub fn llama_of(mob: &Mob) -> Option<&LlamaData> {
    match &mob.species {
        Species::Llama(data) => Some(data),
        Species::TraderLlama(data) => Some(&data.llama),
        _ => None,
    }
}

/// [`llama_of`] mutable.
pub fn llama_of_mut(mob: &mut Mob) -> Option<&mut LlamaData> {
    match &mut mob.species {
        Species::Llama(data) => Some(data),
        Species::TraderLlama(data) => Some(&mut data.llama),
        _ => None,
    }
}

/// Whether `mob` is a llama or a trader llama.
pub fn is_llama(mob: &Mob) -> bool {
    llama_of(mob).is_some()
}

/// The horse base of `mob`, mutable (the llama's or the trader llama's).
fn horse_of_mut(mob: &mut Mob) -> Option<&mut HorseData> {
    match &mut mob.species {
        Species::Llama(data) => Some(&mut data.horse),
        Species::TraderLlama(data) => Some(&mut data.llama.horse),
        _ => None,
    }
}

/// `Llama`'s hooks: LL overrides only the hooks it implements. The trader llama has its own
/// table in [`super::trader_llama`].
pub struct Hooks;

impl super::d1::Hooks for Hooks {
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

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds(mob)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn perform_ranged_attack(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        target: crate::entity::EntityRef,
        power: f32,
    ) {
        perform_ranged_attack(cx, target, power);
    }

    fn player_controls(&self, mob: &Mob, _hands: &[ItemId]) -> bool {
        player_controls(mob)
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

    fn before_remove(&self, world: &mut dyn crate::world::BlockWorld, id: i32) {
        caravan::leave(world, id);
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
    "Strength",
    "ChestedHorse",
    "Items",
    "DecorItem",
];

/// `registerGoals`: the llama's goals in vanilla's call order.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(
        1,
        GoalKind::Horse(super::horse::goals::HorseGoal::RunAroundLikeCrazy(
            super::horse::goals::RunAroundLikeCrazyGoal::new(1.2),
        )),
    );
    goals.add(2, GoalKind::Llama(caravan::LlamaGoal::follow_caravan(2.1)));
    goals.add(
        3,
        GoalKind::RangedAttack(RangedAttackGoal::new(1.25, 40, 20.0)),
    );
    goals.add(3, GoalKind::Panic(PanicGoal::new(1.2)));
    goals.add(4, GoalKind::Breed(BreedGoal::new(1.0)));
    goals.add(
        5,
        GoalKind::Tempt(TemptGoal::for_tag(
            1.25,
            "minecraft:llama_tempt_items",
            false,
        )),
    );
    goals.add(6, GoalKind::FollowParent(FollowParentGoal::new(1.0)));
    goals.add(
        7,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.7)),
    );
    goals.add(
        8,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        9,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let targets = &mut ai.targets;
    targets.add(1, GoalKind::Llama(caravan::LlamaGoal::hurt_by()));
    targets.add(2, GoalKind::Llama(caravan::LlamaGoal::attack_wolf()));
    let _ = type_id;
}

/// `Llama.finalizeSpawn` then `AbstractChestedHorse`'s attribute draw and `AgeableMob`/`Mob`.
pub(crate) fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData) {
    let strength = {
        let random = fin.l();
        let max = if random.next_float() < 0.04 { 5 } else { 3 };
        1 + random.next_int_bounded(max)
    };
    let variant = if let Some(horse) = group.horse {
        horse.variant
    } else {
        let variant = fin.l().next_int_bounded(VARIANTS);
        group.horse = Some(HorseGroup { variant });
        variant
    };
    if let Some(data) = llama_of_mut(fin.mob) {
        data.strength = strength.clamp(1, MAX_STRENGTH);
        data.variant = variant.clamp(0, VARIANTS - 1);
    }
    // `LlamaGroupData` is an `AgeableMobGroupData(true)`: its first member never rolls a baby.
    group.ageable.get_or_insert(AgeableGroup::default());
    let (random, mob) = fin.level_and_mob();
    randomize_chested_attributes(&mut mob.living.attributes, random);
    fin.ageable(group);
    fin.mob_part();
}

/// `AbstractChestedHorse.randomizeAttributes`: only the maximum health, from the level
/// random (the saved attribute list holds just the instances vanilla touched: this one and
/// the follow range the spawn bonus later modifies).
pub fn randomize_chested_attributes(attributes: &mut AttributeMap, random: &mut dyn RandomSource) {
    let health = abstract_horse::generate_max_health(random);
    attributes.set_base(abstract_horse::names::MAX_HEALTH, f64::from(health));
}

/// Writes the llama's synched values: the horse flags, the chest, the strength and the
/// variant (defaults stay unset).
pub fn sync_data(type_id: i32, data: &LlamaData, synched: &mut SynchedData) {
    super::horse::sync_data(type_id, &data.horse, synched);
    if let Some(slot) = index(type_id, "DATA_ID_CHEST") {
        if data.chested {
            synched.set(slot, DataValue::Boolean(true));
        } else {
            synched.reset(slot);
        }
    }
    if let Some(slot) = index(type_id, "DATA_STRENGTH_ID") {
        if data.strength != 0 {
            synched.set(slot, DataValue::Int(data.strength));
        } else {
            synched.reset(slot);
        }
    }
    if let Some(slot) = index(type_id, "DATA_VARIANT_ID") {
        if data.variant != 0 {
            synched.set(slot, DataValue::Int(data.variant));
        } else {
            synched.reset(slot);
        }
    }
}

/// Re-writes the synched values of the llama in `cx`.
fn refresh(cx: &mut MobCtx<'_>) {
    let type_id = cx.type_id();
    let Some(data) = llama_of(cx.mob()).cloned() else {
        return;
    };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}

/// `Animal.checkAnimalSpawnRules`: the block below is in `#minecraft:animals_spawnable_on`
/// and the position is bright enough (a trial spawner ignores the light).
pub fn check_spawn_rules(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    super::horse::check_spawn_rules(world, reason, pos)
}

/// `Llama.isFood`: the item is in `#minecraft:llama_food`.
pub fn is_food(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:llama_food")
}

/// Whether `item` is in `#minecraft:llama_tempt_items`.
pub fn is_tempting(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:llama_tempt_items")
}

/// `Llama.mobInteract` (with `AbstractChestedHorse` and `AbstractHorse`).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    interact_with(cx, player, hand, true)
}

/// [`interact`] with whether the player may mount at the end: a trader llama leashed to its
/// wandering trader refuses the ride (`TraderLlama.doPlayerRide`) but still returns success.
pub fn interact_with(
    cx: &mut MobCtx<'_>,
    player: i32,
    hand: Hand,
    can_ride: bool,
) -> InteractionResult {
    // `AbstractChestedHorse.mobInteract` tests `isVehicle` (carrying a rider).
    if !cx.base().passenger_ids.is_empty() {
        return InteractionResult::Pass;
    }
    let baby = cx.mob().is_baby();
    let tamed = abstract_horse::with_horse(cx.mob(), HorseData::is_tamed).unwrap_or(false);
    let sneaking = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .is_some_and(|facts| facts.sneaking);
    let should_open = !baby && tamed && sneaking;
    if !should_open
        && let Some(item) = super::cow::hand_item(cx, player, hand)
        && item != ItemId::AIR
    {
        // A foal whose player holds a golden dandelion in either hand passes to the
        // `Animal` super (`player.isHolding`, not just the used hand).
        let holding_golden = cx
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
        if baby && holding_golden {
            return InteractionResult::Pass;
        }
        if is_food(item) {
            return fed_food(cx, player, item);
        }
        if !tamed {
            make_mad(cx);
            return InteractionResult::Success(SwingSource::Server);
        }
        if !llama_of(cx.mob()).is_some_and(|data| data.chested) && item.name() == "minecraft:chest"
        {
            equip_chest(cx);
            return InteractionResult::Success(SwingSource::Server);
        }
    }
    // The `Animal` super is the dispatcher's fallback on `Pass`; what remains here is the
    // body slot (a carpet) and then the mount.
    if let Some(item) = super::cow::hand_item(cx, player, hand)
        && item != ItemId::AIR
        && !baby
        && cx.mob().mob.equipment.get(EquipmentSlot::Body).is_empty()
        && equippable_in_body(item)
        && tamed
    {
        equip_carpet(cx, item);
        return InteractionResult::Success(SwingSource::Client);
    }
    if can_ride {
        do_player_ride(cx, player);
    }
    InteractionResult::Success(SwingSource::Client)
}

/// Whether `item` equips in the body slot of a mount (a carpet on a llama).
fn equippable_in_body(item: ItemId) -> bool {
    crate::menu::slot::is_equippable_in_mount(&ItemStack::of(item, 1), EquipmentSlot::Body)
}

/// `equipBodyArmor`: the carpet (its dye colour is the stack's own) into the body slot, then
/// `onEquipItem`'s sound: the equippable's (`entity.llama.swag`) at 1.0/1.0, its seeded sound
/// drawing one `E.nextLong` when the llama is not silent.
fn equip_carpet(cx: &mut MobCtx<'_>, item: ItemId) {
    let stack = ItemStack::of(item, 1);
    cx.mob_mut()
        .mob
        .equipment
        .set(EquipmentSlot::Body, stack.clone());
    if cx.base().silent {
        return;
    }
    if let Some(equippable) = crate::menu::slot::equippable(&stack)
        && let Some(holder) = equippable.equip_sound.as_ref()
    {
        let _seed = cx.e().next_long();
        if let Some(sound) = equip_sound_id(holder) {
            cx.sound(sound, 1.0, 1.0);
        }
    }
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

/// The legacy `DecorItem` key of an old llama save (its carpet), read into the body slot when
/// the modern `equipment` compound left it empty (the role of the datafixer that moved it).
pub fn convert_legacy_equipment(mob: &mut Mob, nbt: &Compound) {
    if !is_llama(mob) || !mob.mob.equipment.get(EquipmentSlot::Body).is_empty() {
        return;
    }
    let Some(stored) = nbt.compound("DecorItem") else {
        return;
    };
    if let Ok(stack) = ItemStack::from_nbt(stored)
        && !stack.is_empty()
    {
        mob.mob.equipment.set(EquipmentSlot::Body, stack);
    }
}

/// `doPlayerRide`: the player mounts the llama.
fn do_player_ride(cx: &mut MobCtx<'_>, player: i32) {
    if let Some(data) = llama_of_mut(cx.mob_mut()) {
        data.horse.eating = false;
        data.horse.stand_counter = 0;
    }
    if cx.base().vehicle.is_none() {
        crate::entity::mount::mount_player(cx.world, cx.players, player, cx.id);
    }
    refresh(cx);
}

/// `makeMad`: the angry sound (a llama never rears).
fn make_mad(cx: &mut MobCtx<'_>) {
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.llama.angry") {
        let volume = super::super::living::sound_volume(cx.type_id());
        let pitch = super::super::sounds::voice_pitch(cx);
        cx.sound(sound, volume, pitch);
    }
}

/// `equipChest`: the chest flag, its sound and a fresh inventory.
fn equip_chest(cx: &mut MobCtx<'_>) {
    if let Some(data) = llama_of_mut(cx.mob_mut()) {
        data.chested = true;
        data.create_inventory();
    }
    let jitter = cx.e().next_float() - cx.e().next_float();
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.llama.chest") {
        cx.sound(sound, 1.0, jitter * 0.2 + 1.0);
    }
    refresh(cx);
}

/// `fedFood`: eats the item (the caller consumes it when the result consumes the action).
/// An uneaten item answers the no-super `Pass` vanilla's server side returns: the
/// official chain returns `fedFood`'s result directly, so the shared `Animal` path
/// never runs (wheat does not breed the llama), but the caller still sees a plain
/// `Pass` and the item's own use goes on.
fn fed_food(cx: &mut MobCtx<'_>, player: i32, item: ItemId) -> InteractionResult {
    if handle_eating(cx, player, item) {
        InteractionResult::Success(SwingSource::Server)
    } else {
        InteractionResult::PassNoSuper
    }
}

/// `Llama.handleEating`: wheat (10 s, temper 3, heal 2) and a hay block (90 s, temper 6,
/// heal 10, in love when tamed and adult — that alone uses the hay block); heals, ages up
/// and raises the temper, with the eat sound last.
fn handle_eating(cx: &mut MobCtx<'_>, player: i32, item: ItemId) -> bool {
    let (age_up, temper, heal) = match item.name() {
        "minecraft:wheat" => (10, 3, 2.0_f32),
        "minecraft:hay_block" => (90, 6, 10.0_f32),
        _ => return false,
    };
    let mut used = false;
    let tamed = abstract_horse::with_horse(cx.mob(), HorseData::is_tamed).unwrap_or(false);
    if item.name() == "minecraft:hay_block" {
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
    let current = abstract_horse::with_horse(cx.mob(), |horse| horse.temper).unwrap_or(0);
    let max_temper = abstract_horse::max_temper(cx.mob());
    if temper > 0
        && (used || !tamed)
        && current < max_temper
        && let Some(horse) = horse_of_mut(cx.mob_mut())
    {
        horse.modify_temper_capped(temper, max_temper);
        used = true;
    }
    if used {
        eating(cx);
    }
    used
}

/// `Llama.canMate`'s own part (the trader llama inherits it): both parents must be able to
/// parent ([`abstract_horse::can_parent`]); the species pair and the love are shared.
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

/// `eating()`: the mouth animation and the eat sound with a drawn pitch.
fn eating(cx: &mut MobCtx<'_>) {
    if let Some(data) = llama_of_mut(cx.mob_mut()) {
        data.horse.mouth_counter = 1;
        data.horse.open_mouth = true;
    }
    refresh(cx);
    let jitter = cx.e().next_float() - cx.e().next_float();
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.llama.eat") {
        cx.sound(sound, 1.0, 1.0 + jitter * 0.2);
    }
}

/// `AbstractHorse.getControllingPassenger`: a rider controls a llama only when it is
/// saddled (in normal play a llama wears a carpet, never a saddle, so a rider cannot
/// steer it at all).
pub fn player_controls(mob: &Mob) -> bool {
    super::super::saddle::is_saddled(mob)
}

/// `AbstractHorse.canJump`: saddled.
pub fn can_jump(mob: &Mob) -> bool {
    super::horse::can_jump(mob)
}

/// `AbstractHorse.onPlayerJump`: charge the jump bar when saddled. A llama cannot rear
/// (`canPerformRearing` is false), so a charge never stands it.
pub fn on_player_jump(cx: &mut MobCtx<'_>, power: i32) {
    if !super::super::saddle::is_saddled(cx.mob()) {
        return;
    }
    if let Some(data) = llama_of_mut(cx.mob_mut()) {
        data.horse.allow_stand_sliding = power >= 0;
        data.horse.player_jump_pending_scale =
            crate::entity::riding::jump_pending_scale(power.max(0));
    }
}

/// `AbstractHorse.handleStartJump` with `Llama`'s inherited `playJumpSound`: allow stand
/// sliding, no rearing (a llama cannot rear), and the horse jump sound at 0.4/1.0.
pub fn handle_start_jump(cx: &mut MobCtx<'_>, scale: f32) {
    let _ = scale;
    if let Some(data) = llama_of_mut(cx.mob_mut()) {
        data.horse.allow_stand_sliding = true;
    }
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.horse.jump") {
        cx.sound(sound, 0.4, 1.0);
    }
}

/// `AbstractHorse.handleStopJump`: nothing.
pub fn handle_stop_jump(cx: &mut MobCtx<'_>) {
    super::horse::handle_stop_jump(cx);
}

/// `AbstractHorse.tickRidden`: the rider's look turns the llama, and a charged jump
/// launches on a grounded tick.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
    super::horse::tick_ridden(cx, rider, input);
}

/// `AbstractHorse.getRiddenInput`: halved sideways, quartered backwards (and nothing
/// without a saddle).
pub fn ridden_input(mob: &Mob, input: crate::entity::riding::RideInput) -> Vec3 {
    super::horse::ridden_input(mob, input)
}

/// `AbstractHorse.getRiddenSpeed`: the movement-speed attribute.
pub fn ridden_speed(mob: &Mob) -> f32 {
    super::horse::ridden_speed(mob)
}

/// `Llama.performRangedAttack`: spit at the target.
pub fn perform_ranged_attack(
    cx: &mut crate::entity::ai::AiCx<'_, '_>,
    target: crate::entity::EntityRef,
    _power: f32,
) {
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    let pos = cx.mob.base().pos;
    let eye = cx.mob.eye_pos();
    let width = cx.mob.base().width;
    let body_yaw = cx.mob.mob().mob.body.body_yaw;
    // `LlamaSpit`'s constructor: half the width plus one to the llama's sides, at eye − 0.1.
    #[allow(clippy::manual_midpoint, reason = "vanilla's (width + 1.0F) * 0.5F")]
    let lateral = (width + 1.0) * 0.5;
    let angle = body_yaw * DEG_TO_RAD;
    let start = Vec3::new(
        pos.x - f64::from(lateral * mth_sin(f64::from(angle))),
        eye.y - f64::from(0.1_f32),
        pos.z + f64::from(lateral * mth_cos(f64::from(angle))),
    );
    // `spit(target)`: from the llama to the target's feet plus a third of its height.
    let height = facts.bounding_box[4] - facts.bounding_box[1];
    let target_y = facts.pos.y + height * 0.333_333_333_333_333_3;
    let xd = facts.pos.x - pos.x;
    let yd = target_y - start.y;
    let zd = facts.pos.z - pos.z;
    let yo = (xd * xd + zd * zd).sqrt() * f64::from(0.2_f32);
    let owner = cx.mob.base().uuid;
    spawn_spit(cx.mob, start, owner, Vec3::new(xd, yd + yo, zd));
    if !cx.mob.base().silent {
        let jitter = cx.mob.e().next_float() - cx.mob.e().next_float();
        if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.llama.spit") {
            cx.mob.sound(sound, 1.0, 1.0 + jitter * 0.2);
        }
    }
    if let Some(data) = llama_of_mut(cx.mob.mob_mut()) {
        data.did_spit = true;
    }
}

/// `(float) (Math.PI / 180)`: degrees to radians as vanilla's float constant.
#[allow(clippy::cast_possible_truncation, reason = "Java's float cast")]
const DEG_TO_RAD: f32 = (std::f64::consts::PI / 180.0) as f32;

/// `Projectile.spawnProjectileUsingShoot(spit, level, ItemStack.EMPTY, ...)`: the spit record
/// (its UUID from `E`), the shot (three `E` triangles), Paper's `projectile.launch` hook, the
/// add. The spit's id, `None` when the hook cancelled it.
fn spawn_spit(cx: &mut MobCtx<'_>, start: Vec3, owner: u128, direction: Vec3) -> Option<i32> {
    let name = "minecraft:llama_spit";
    let mut entity = crate::interaction::shoot::fresh_projectile(cx.world, name, start, owner)?;
    crate::entity::projectile::shoot::shoot(
        &mut entity.base,
        &mut cx.world.context().entity_random,
        direction,
        1.5,
        10.0,
    );
    let launch = crate::hooks::ProjectileLaunch {
        projectile: entity.base.id,
        projectile_type: name,
        shooter: Some(crate::entity::EntityRef::Stored(cx.id)),
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if hooks
        .ask(|hooks| hooks.projectile_launch(scope, &launch))
        .is_cancelled()
    {
        return None;
    }
    Some(crate::entity::projectile::shoot::spawn_projectile(
        cx.world, entity, None, None,
    ))
}

/// `Llama.getBreedOffspring`: the initiating parent's kind of child (a trader llama
/// for a trader parent), the mixed attributes, the strength
/// `nextInt(max(parents)) + 1` (a 3 % bonus point) and one parent's variant.
pub fn get_breed_offspring(
    cx: &mut MobCtx<'_>,
    partner: i32,
) -> super::super::breeding::BreedOffspring {
    use super::super::breeding::BreedOffspring;
    let Some(partner_data) = cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .and_then(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => llama_of(mob).cloned(),
            _ => None,
        })
    else {
        return BreedOffspring::Generic;
    };
    let Some(own) = llama_of(cx.mob()).cloned() else {
        return BreedOffspring::Generic;
    };
    let pos = cx.base().pos;
    // `makeNewLlama` of the initiating parent: a trader llama makes a trader llama
    // (marked persistent below), a plain llama a plain llama.
    let trader_parent = matches!(cx.mob().species, Species::TraderLlama(_));
    let child_type = crate::entity::types::type_id(if trader_parent {
        "minecraft:trader_llama"
    } else {
        "minecraft:llama"
    });
    let Some(child_type) = child_type else {
        return BreedOffspring::Generic;
    };
    // The parent's `E` draws first, in vanilla's order: `setOffspringAttributes` (health, jump
    // strength and movement speed, each three doubles), the strength, the variant. Plank's
    // child constructor draws from the same shared `E`, so it is created after them (vanilla's
    // child has its own random and draws nothing from the parent's).
    let their_attributes = cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map_or_default(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => mob.living.attributes.clone(),
            _ => AttributeMap::default(),
        });
    let own_attributes = cx.mob().living.attributes.clone();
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
    let mut mixed = [(abstract_horse::names::MAX_HEALTH, 0.0_f64); 3];
    for (slot, (name, min, max)) in mixed.iter_mut().zip(ranges) {
        let a = own_attributes.base(name);
        let b = their_attributes.base(name);
        let value =
            abstract_horse::create_offspring_attribute(a, b, min, max, || cx.e().next_double());
        *slot = (name, value);
    }
    // `setStrength`: nextInt(max(parent strengths)) + 1, a 3 % bonus.
    let max_strength = own.strength.max(partner_data.strength).max(1);
    let mut strength = cx.e().next_int(max_strength) + 1;
    if cx.e().next_float() < 0.03 {
        strength += 1;
    }
    let variant = if cx.e().next_boolean() {
        own.variant
    } else {
        partner_data.variant
    };
    // `makeNewLlama`: the child, after every parent draw.
    let mut child = super::super::spawn::create(cx.world, child_type, pos);
    if let crate::entity::EntityKind::Mob(child_mob) = &mut child.kind {
        if trader_parent {
            child_mob.mob.persistence_required = true;
        }
        for (name, value) in mixed {
            child_mob.living.attributes.set_base(name, value);
        }
        if let Some(data) = llama_of_mut(child_mob) {
            data.set_strength(strength);
            data.set_variant(variant);
        }
    }
    BreedOffspring::Child(Box::new(child))
}

/// The mob's sound events: the llama set.
pub fn sounds(mob: &Mob) -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    let _ = mob;
    MobSoundSet {
        ambient: sound_id("minecraft:entity.llama.ambient"),
        hurt: sound_id("minecraft:entity.llama.hurt"),
        death: sound_id("minecraft:entity.llama.death"),
        step: sound_id("minecraft:entity.llama.step"),
    }
}

pub mod caravan;
pub mod goals;

#[cfg(test)]
mod tests;
