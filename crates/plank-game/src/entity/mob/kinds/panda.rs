//! `minecraft:panda` (M11d PN): the genes, the synched state, the panda goals, eating,
//! rolling and sneezing, breeding genetics and the bamboo-jungle spawn.
//!
//! **Saved keys** ([`PandaData`], [`KEYS`]): `MainGene` and `HiddenGene`, each the gene's enum
//! name (a missing or unknown name reads as normal). The counters, the flags and the
//! animation amounts are runtime state, not saved.
//!
//! **Synched values** ([`sync_data`]): `UNHAPPY_COUNTER`, `SNEEZE_COUNTER`, `EAT_COUNTER`,
//! `MAIN_GENE_ID`, `HIDDEN_GENE_ID` and `DATA_ID_FLAGS` (bit 2 sneezing, 4 rolling, 8 sitting,
//! 16 lying on back); a default stays unset.
//!
//! **Spawn** (`Hooks::finalize`): two level-random gene draws, the attribute effects, then
//! the ageable group (baby chance 0.2) and `Mob`'s part. The spawn rule is the animal one
//! (the block below in `#minecraft:animals_spawnable_on`, bright enough).
//!
//! **Behaviour** (`Hooks::post_tick`, `Hooks::before_hurt`, `Hooks::interact`,
//! `Hooks::move_control_tick`): the panda's own tick (the worried sit, the counters, the
//! sneeze and roll, eating and the animation amounts), standing up when hurt, the food and
//! breeding interaction, and the move control that does nothing while the panda cannot
//! perform an action.
//!
//! Known differences: the cross-goal look-at of the breed goal, the eating particles (their
//! draws are kept), the passenger attachment of the baby box, the bite flag and the bite
//! sound (the attack path has no species hook), and the item pickup is the generic one with
//! the panda's own hand rule.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::breeding::{self, BreedOffspring};
use super::super::sounds::MobSoundSet;
use super::super::spawn::{AgeableGroup, Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::attribute::map::AttributeMap;
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::{FollowParentGoal, TemptGoal};
use crate::entity::ai::goal::look::RandomLookAroundGoal;
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, post_equip_event};

pub mod genes;
pub mod goals;

pub use genes::Gene;
use goals::{
    PandaAttackGoal, PandaAvoidGoal, PandaBreedGoal, PandaGoal, PandaHurtByTargetGoal,
    PandaLieOnBackGoal, PandaLookAtPlayerGoal, PandaPanicGoal, PandaRollGoal, PandaSitGoal,
    PandaSneezeGoal,
};

/// The flags-byte bit of the sneezing flag.
pub const FLAG_SNEEZE: u8 = 2;
/// The flags-byte bit of the rolling flag.
pub const FLAG_ROLL: u8 = 4;
/// The flags-byte bit of the sitting flag.
pub const FLAG_SIT: u8 = 8;
/// The flags-byte bit of the lying-on-back flag.
pub const FLAG_ON_BACK: u8 = 16;

/// The total roll steps (`Panda.TOTAL_ROLL_STEPS`).
pub const TOTAL_ROLL_STEPS: i32 = 32;
/// The unhappy time (`Panda.TOTAL_UNHAPPY_TIME`).
pub const TOTAL_UNHAPPY_TIME: i32 = 32;
/// The eat counter's step interval (`Panda.EAT_TICK_INTERVAL`).
pub const EAT_TICK_INTERVAL: i32 = 5;

/// `Panda`'s fields: the genes and flags (synched), the counters and the runtime animation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PandaData {
    /// `MAIN_GENE_ID`: the main gene.
    pub main_gene: Gene,
    /// `HIDDEN_GENE_ID`: the hidden gene.
    pub hidden_gene: Gene,
    /// `UNHAPPY_COUNTER`: counts down after a failed breed attempt.
    pub unhappy_counter: i32,
    /// `SNEEZE_COUNTER`: counts up while sneezing.
    pub sneeze_counter: i32,
    /// `EAT_COUNTER`: above 0 while eating.
    pub eat_counter: i32,
    /// `DATA_ID_FLAGS`: the sneeze, roll, sit and on-back bits.
    pub flags: u8,
    /// `sitAmount` (client animation, not saved).
    pub sit_amount: f32,
    /// `sitAmountO`.
    pub sit_amount_o: f32,
    /// `onBackAmount`.
    pub on_back_amount: f32,
    /// `onBackAmountO`.
    pub on_back_amount_o: f32,
    /// `rollAmount`.
    pub roll_amount: f32,
    /// `rollAmountO`.
    pub roll_amount_o: f32,
    /// `rollCounter`.
    pub roll_counter: i32,
    /// `rollDelta`.
    pub roll_delta: Vec3,
    /// `gotBamboo`: a player took food from it while it had a target.
    pub got_bamboo: bool,
    /// `didBite`: it bit a target while not aggressive.
    pub did_bite: bool,
}

impl PandaData {
    /// `readAdditionalSaveData`'s species part: the two genes (normal when absent).
    pub fn load(&mut self, nbt: &Compound) {
        self.main_gene = nbt
            .string("MainGene")
            .and_then(Gene::by_name)
            .unwrap_or_default();
        self.hidden_gene = nbt
            .string("HiddenGene")
            .and_then(Gene::by_name)
            .unwrap_or_default();
    }

    /// `addAdditionalSaveData`'s species part, in source order.
    pub fn save(&self, out: &mut Compound) {
        out.insert("MainGene", Tag::String(self.main_gene.name().to_owned()));
        out.insert(
            "HiddenGene",
            Tag::String(self.hidden_gene.name().to_owned()),
        );
    }

    /// `getVariant()`: the displayed gene from the two.
    pub const fn variant(&self) -> Gene {
        Gene::variant_from(self.main_gene, self.hidden_gene)
    }

    /// `isLazy()`.
    pub const fn is_lazy(&self) -> bool {
        matches!(self.variant(), Gene::Lazy)
    }

    /// `isWorried()`.
    pub const fn is_worried(&self) -> bool {
        matches!(self.variant(), Gene::Worried)
    }

    /// `isPlayful()`.
    pub const fn is_playful(&self) -> bool {
        matches!(self.variant(), Gene::Playful)
    }

    /// `isBrown()`.
    pub const fn is_brown(&self) -> bool {
        matches!(self.variant(), Gene::Brown)
    }

    /// `isWeak()`.
    pub const fn is_weak(&self) -> bool {
        matches!(self.variant(), Gene::Weak)
    }

    /// `isAggressive()`.
    pub const fn is_aggressive(&self) -> bool {
        matches!(self.variant(), Gene::Aggressive)
    }

    /// `isSneezing()`.
    pub const fn is_sneezing(&self) -> bool {
        self.flags & FLAG_SNEEZE != 0
    }

    /// `isSitting()`.
    pub const fn is_sitting(&self) -> bool {
        self.flags & FLAG_SIT != 0
    }

    /// `isOnBack()`.
    pub const fn is_on_back(&self) -> bool {
        self.flags & FLAG_ON_BACK != 0
    }

    /// `isRolling()`.
    pub const fn is_rolling(&self) -> bool {
        self.flags & FLAG_ROLL != 0
    }

    /// `isEating()`: the eat counter is positive.
    pub const fn is_eating(&self) -> bool {
        self.eat_counter > 0
    }

    /// `setFlag(flag, value)`.
    pub fn set_flag(&mut self, flag: u8, value: bool) {
        if value {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    /// `sit(value)`.
    pub fn sit(&mut self, value: bool) {
        self.set_flag(FLAG_SIT, value);
    }

    /// `setOnBack(value)`.
    pub fn set_on_back(&mut self, value: bool) {
        self.set_flag(FLAG_ON_BACK, value);
    }

    /// `roll(value)`.
    pub fn roll(&mut self, value: bool) {
        self.set_flag(FLAG_ROLL, value);
    }

    /// `sneeze(value)`: clearing the flag also resets the counter.
    pub fn sneeze(&mut self, value: bool) {
        self.set_flag(FLAG_SNEEZE, value);
        if !value {
            self.sneeze_counter = 0;
        }
    }

    /// `eat(value)`: the eat counter to 1 or 0.
    pub fn eat(&mut self, value: bool) {
        self.eat_counter = i32::from(value);
    }

    /// `setAttributes()`: a weak variant's max health and a lazy one's speed. Only ever set:
    /// an attribute keeps its base after the genes change.
    pub fn set_attributes(&self, attributes: &mut AttributeMap) {
        if self.is_weak() {
            attributes.set_base("minecraft:max_health", 10.0);
        }
        if self.is_lazy() {
            attributes.set_base("minecraft:movement_speed", f64::from(0.07_f32));
        }
    }
}

/// The panda fields of `species`, if it is a panda.
pub const fn data(species: &Species) -> Option<&PandaData> {
    match species {
        Species::Panda(data) => Some(data),
        _ => None,
    }
}

/// The panda fields of `species`, mutably.
pub const fn data_mut(species: &mut Species) -> Option<&mut PandaData> {
    match species {
        Species::Panda(data) => Some(data),
        _ => None,
    }
}

/// The panda fields of the mob in `cx`, cloned.
pub(super) fn panda_data(cx: &MobCtx<'_>) -> Option<PandaData> {
    data(&cx.mob().species).cloned()
}

/// Changes the panda fields of the mob in `cx` and writes its synched values.
pub(super) fn update(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut PandaData)) {
    let type_id = cx.type_id();
    let data = match data_mut(&mut cx.mob_mut().species) {
        Some(data) => {
            f(data);
            data.clone()
        }
        None => return,
    };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}

/// `isInWater()`: the move state's flag or water at the mob's block.
pub fn in_water(cx: &MobCtx<'_>) -> bool {
    cx.base().physics.in_water
        || crate::fluids::state::fluid_state(cx.world.state(cx.base().block_pos())).is_water()
}

/// `isScared()`: the worried variant in a thunderstorm.
pub fn is_scared(cx: &MobCtx<'_>) -> bool {
    panda_data(cx).is_some_and(|data| data.is_worried()) && cx.environment().thundering
}

/// `canPerformAction()`: not lying on the back, scared, eating, rolling or sitting.
pub fn can_perform_action(cx: &MobCtx<'_>) -> bool {
    let Some(data) = panda_data(cx) else {
        return false;
    };
    !data.is_on_back()
        && !is_scared(cx)
        && !data.is_eating()
        && !data.is_rolling()
        && !data.is_sitting()
}

/// [`can_perform_action`] of the stored mob `id`.
fn stored_can_perform_action(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    let Some(data) = data(&mob.species) else {
        return false;
    };
    !(data.is_on_back()
        || (data.is_worried() && world.context_ref().environment.thundering)
        || data.is_eating()
        || data.is_rolling()
        || data.is_sitting())
}

/// Whether `item` is in the item tag `tag`.
fn item_tagged(item: ItemId, tag: &'static str) -> bool {
    plank_data::tags::static_tag("minecraft:item", tag)
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `isFood`: the `minecraft:panda_food` tag.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:panda_food")
}

/// `canPickUpAndEat`: the item entity's stack is `#minecraft:panda_eats_from_ground`, it is
/// alive and has no pickup delay.
fn can_pick_up_and_eat(entity: &crate::entity::Entity) -> bool {
    let EntityKind::Item(item) = &entity.kind else {
        return false;
    };
    entity.base.is_alive()
        && item.pickup_delay == 0
        && item_tagged(item.stack().item(), "minecraft:panda_eats_from_ground")
}

/// `Panda.canPickUpAndEat` for an item stack: the main hand is empty and the item is
/// `#minecraft:panda_eats_from_ground`.
pub(crate) fn can_pick_up_and_eat_item(cx: &MobCtx<'_>, stack: &ItemStack) -> bool {
    cx.mob()
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .is_empty()
        && item_tagged(stack.item(), "minecraft:panda_eats_from_ground")
}

/// `Panda.pickUpItem`'s equipment part: the whole stack to the main hand, whose drop is then
/// guaranteed.
pub(crate) fn pick_up_item(cx: &mut MobCtx<'_>, stack: &ItemStack) -> bool {
    if !can_pick_up_and_eat_item(cx, stack) {
        return false;
    }
    set_hand(cx, stack.clone());
    cx.mob_mut()
        .mob
        .drop_chances
        .set(EquipmentSlot::Mainhand, 2.0);
    true
}

/// `setItemSlot(MAINHAND, stack)`: the change is announced, and the old stack returned.
fn set_hand(cx: &mut MobCtx<'_>, stack: ItemStack) -> ItemStack {
    let equipment = &mut cx.mob_mut().mob.equipment;
    let old = equipment.set(EquipmentSlot::Mainhand, stack.clone());
    let wearer = EntityRef::Stored(cx.id);
    post_equip_event(
        &mut *cx.world,
        wearer,
        EquipmentSlot::Mainhand,
        &old,
        &stack,
    );
    old
}

/// The ids of the panda-eatable item entities within `range` of `cx`'s mob's box.
pub(super) fn nearby_ground_food(cx: &MobCtx<'_>, range: f64) -> Vec<i32> {
    use crate::entity::index::IndexEntry;

    let area =
        crate::entity::ai::goal::target::inflate(cx.base().bounding_box(), range, range, range);
    let entities = &cx.world.context_ref().entities;
    let mut out = Vec::new();
    for entry in entities.query(&area, |_| true) {
        let IndexEntry::Entity(id) = entry else {
            continue;
        };
        if entities.get(id).is_some_and(can_pick_up_and_eat) {
            out.push(id);
        }
    }
    out
}

/// The species part of handing something to a panda. The caller uses up the
/// player's item when the answer consumes the action (the framework convention).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    offer_hand_item(cx, player, hand)
}

/// The hand's offer in precedence order: a scared panda refuses everything
/// first, a panda on its back only stands up, then food is dealt with, and a
/// baby's golden dandelion falls through to the breeding answer last.
fn offer_hand_item(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    use crate::interaction::use_on::SwingSource;

    let Some(offered_item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if is_scared(cx) {
        // `Panda.mobInteract` returns `PASS` without its super: the no-super pass
        // keeps the dispatcher's breeding fallback out of it.
        return InteractionResult::PassNoSuper;
    }
    if panda_data(cx).is_some_and(|posture| posture.is_on_back()) {
        update(cx, |posture| posture.set_on_back(false));
        // Waking up uses no item officially, whatever the hand holds.
        return InteractionResult::SuccessWithoutItem(SwingSource::Client);
    }
    if is_food(offered_item) {
        return offer_food_snack(cx, player, offered_item);
    }
    if cx.mob().is_baby() && offered_item.name() == "minecraft:golden_dandelion" {
        return breeding::interact(cx, player, hand);
    }
    InteractionResult::Pass
}

/// A growing youngster fed a snack ages up before the baby and breeding answers
/// are even considered. The aging amount does its integer division first, then
/// widens and scales: grouping matters here.
fn grow_youngster_with_snack(cx: &mut MobCtx<'_>) -> Option<InteractionResult> {
    use crate::interaction::use_on::SwingSource;

    if !breeding::can_age_up(cx.mob()) {
        return None;
    }
    let age_now = breeding::age(cx.mob());
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "the aging amount goes int to float to int"
    )]
    let grown_seconds = ((-age_now / 20) as f32 * 0.1) as i32;
    breeding::age_up(cx, grown_seconds, true);
    Some(InteractionResult::Success(SwingSource::Client))
}

/// Settle an adult with the offered snack: sit and start eating first, then put
/// the snack in hand, and only then drop whatever was displaced (a creative
/// giver's displaced stack simply vanishes).
fn settle_for_snack(
    cx: &mut MobCtx<'_>,
    player: i32,
    offered_item: plank_items::ItemId,
) -> InteractionResult {
    use crate::interaction::use_on::SwingSource;

    // Already settled (sitting, or in water where settling is off): a further
    // offer changes nothing.
    if panda_data(cx).is_some_and(|posture| posture.is_sitting()) || in_water(cx) {
        return InteractionResult::Pass;
    }
    try_to_sit(cx);
    update(cx, |posture| posture.eat(true));
    let displaced_stack = set_hand(cx, ItemStack::of(offered_item, 1));
    drop_displaced_snack(cx, player, displaced_stack);
    InteractionResult::Success(SwingSource::Server)
}

/// Whether the giving player is in creative mode (and so gives for free).
fn giver_has_unlimited_supply(cx: &MobCtx<'_>, player: i32) -> bool {
    cx.world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .is_some_and(|facts| facts.game_mode == plank_types::GameMode::Creative)
}

/// Drop the displaced stack in the world, unless it was empty or the giver is
/// creative.
fn drop_displaced_snack(cx: &mut MobCtx<'_>, player: i32, displaced_stack: ItemStack) {
    if !displaced_stack.is_empty() && !giver_has_unlimited_supply(cx, player) {
        super::chicken::spawn_at_location(cx, displaced_stack);
    }
}

/// Food offered to the panda: note the bamboo when it has a quarry, grow a
/// youngster that can still age, pass on a baby that cannot, set an adult in
/// love, and otherwise settle it with the snack in hand.
fn offer_food_snack(
    cx: &mut MobCtx<'_>,
    player: i32,
    offered_item: plank_items::ItemId,
) -> InteractionResult {
    use crate::interaction::use_on::SwingSource;

    if cx.mob().mob.target.is_some() {
        update(cx, |posture| posture.got_bamboo = true);
    }
    if let Some(growth_answer) = grow_youngster_with_snack(cx) {
        return growth_answer;
    }
    if cx.mob().is_baby() {
        return InteractionResult::Pass;
    }
    let adult_age = breeding::age(cx.mob());
    if adult_age == 0 && breeding::can_fall_in_love(cx.mob()) {
        breeding::set_in_love(cx, Some(player));
        return InteractionResult::Success(SwingSource::Server);
    }
    settle_for_snack(cx, player, offered_item)
}

/// `tryToSit()`: not in water: no forward input, the navigation stops and it sits.
fn try_to_sit(cx: &mut MobCtx<'_>) {
    if in_water(cx) {
        return;
    }
    cx.mob_mut().mob.body.zza = 0.0;
    let id = cx.id;
    if cx
        .with_other_ai(id, |ai, _| {
            crate::entity::ai::Navigator::stop(&mut ai.navigation);
        })
        .is_none()
    {
        cx.mob_mut()
            .mob
            .ai_inbox
            .push(crate::entity::mob::state::AiNote::StopNavigation);
    }
    update(cx, |data| data.sit(true));
}

/// `getAmbientSound` by variant, then the plain hurt, death and step sounds.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let ambient = match data(&mob.species).map_or(Gene::Normal, PandaData::variant) {
        Gene::Aggressive => "minecraft:entity.panda.aggressive_ambient",
        Gene::Worried => "minecraft:entity.panda.worried_ambient",
        _ => "minecraft:entity.panda.ambient",
    };
    MobSoundSet {
        ambient: super::super::sounds::sound_id(ambient),
        hurt: super::super::sounds::sound_id("minecraft:entity.panda.hurt"),
        death: super::super::sounds::sound_id("minecraft:entity.panda.death"),
        step: super::super::sounds::sound_id("minecraft:entity.panda.step"),
    }
}

/// Plays the panda sound `name` at the mob, volume and pitch as given.
fn play(cx: &mut MobCtx<'_>, name: &str, volume: f32, pitch: f32) {
    if let Some(sound) = super::super::sounds::sound_id(name) {
        cx.sound(sound, volume, pitch);
    }
}

/// `registerGoals` in insertion order.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(
        2,
        GoalKind::Panda(PandaGoal::Panic(PandaPanicGoal::new(2.0))),
    );
    goals.add(
        2,
        GoalKind::Panda(PandaGoal::Breed(PandaBreedGoal::new(1.0))),
    );
    goals.add(
        3,
        GoalKind::Panda(PandaGoal::Attack(PandaAttackGoal::new(1.2, true))),
    );
    goals.add(
        4,
        GoalKind::Tempt(TemptGoal::for_tag(1.0, "minecraft:panda_food", false)),
    );
    for (class, distance) in [(EntityClass::Player, 8.0), (EntityClass::Monster, 4.0)] {
        goals.add(
            6,
            GoalKind::Panda(PandaGoal::Avoid(PandaAvoidGoal::new(
                class, distance, 2.0, 2.0,
            ))),
        );
    }
    goals.add(7, GoalKind::Panda(PandaGoal::Sit(PandaSitGoal::default())));
    goals.add(
        8,
        GoalKind::Panda(PandaGoal::LieOnBack(PandaLieOnBackGoal::default())),
    );
    goals.add(8, GoalKind::Panda(PandaGoal::Sneeze(PandaSneezeGoal)));
    goals.add(
        9,
        GoalKind::Panda(PandaGoal::LookAtPlayer(PandaLookAtPlayerGoal::new(
            EntityClass::Player,
            6.0,
        ))),
    );
    goals.add(
        10,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    goals.add(12, GoalKind::Panda(PandaGoal::Roll(PandaRollGoal)));
    goals.add(13, GoalKind::FollowParent(FollowParentGoal::new(1.25)));
    goals.add(
        14,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    ai.targets.add(
        1,
        GoalKind::Panda(PandaGoal::HurtByTarget(PandaHurtByTargetGoal::new())),
    );
}

/// `finalizeSpawn`: two level draws for the genes, the attribute effects, then the ageable
/// group (0.2 baby chance) and `Mob`'s part.
pub(crate) fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData) {
    let main = Gene::random(fin.l());
    let hidden = Gene::random(fin.l());
    if let Species::Panda(data) = &mut fin.mob.species {
        data.main_gene = main;
        data.hidden_gene = hidden;
        data.set_attributes(&mut fin.mob.living.attributes);
    }
    group.ageable.get_or_insert(AgeableGroup {
        baby_chance: 0.2,
        ..AgeableGroup::default()
    });
    fin.ageable(group);
    fin.mob_part();
}

/// `Animal.checkAnimalSpawnRules`: the block below in `#minecraft:animals_spawnable_on` and
/// bright enough (a trial spawner ignores the light).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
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

/// `PathfinderMob.checkSpawnRules`: the walk target value at the mob's block is at least 0.
pub fn check_mob_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    if plank_data::blocks::block_of_state(world.state(below))
        .is_some_and(|block| block.name == "minecraft:grass_block")
    {
        return true;
    }
    crate::entity::ai::random_pos::light_cost(world, pos) >= 0.0
}

/// The panda's posture and counters, after the living tick.
pub fn tick(cx: &mut MobCtx<'_>) {
    advance_posture_and_counters(cx);
}

/// A worried panda in a dry thunderstorm sits down and stops eating; a worried
/// panda that is not eating otherwise stands back up.
fn apply_thunder_worry(posture: &mut PandaData, storm_flag: bool, soaked_flag: bool) {
    if !posture.is_worried() {
        return;
    }
    if storm_flag && !soaked_flag {
        posture.sit(true);
        posture.eat(false);
    } else if !posture.is_eating() {
        posture.sit(false);
    }
}

/// The unhappy spell counts down, sounding at its two marks before the step down.
fn advance_unhappy_mood(cx: &mut MobCtx<'_>, posture: &mut PandaData) {
    if posture.unhappy_counter <= 0 {
        return;
    }
    if posture.unhappy_counter == 29 || posture.unhappy_counter == 14 {
        play(cx, "minecraft:entity.panda.cant_breed", 1.0, 1.0);
    }
    posture.unhappy_counter -= 1;
}

/// A sneeze fit counts up: the first step sounds, the step past twenty ends the
/// fit and lets the after-sneeze bustle happen.
fn advance_sneeze_fit(cx: &mut MobCtx<'_>, posture: &mut PandaData) {
    if !posture.is_sneezing() {
        return;
    }
    posture.sneeze_counter += 1;
    if posture.sneeze_counter > 20 {
        posture.sneeze(false);
        after_sneeze(cx);
    } else if posture.sneeze_counter == 1 {
        play(cx, "minecraft:entity.panda.pre_sneeze", 1.0, 1.0);
    }
}

/// One posture pass in block order: the worry flags, the quarry-less bamboo
/// flags, the unhappy and sneeze counters, the roll (or its reset), the sitting
/// pitch, then the three ease amounts with the meal step between them, and the
/// whole record written back.
fn advance_posture_and_counters(cx: &mut MobCtx<'_>) {
    let Some(mut posture) = panda_data(cx) else {
        return;
    };
    let storm_flag = cx.environment().thundering;
    let soaked_flag = in_water(cx);
    apply_thunder_worry(&mut posture, storm_flag, soaked_flag);
    // With nobody in its sights, the bamboo flags from an engagement lapse.
    if cx.mob().mob.target.is_none() {
        posture.got_bamboo = false;
        posture.did_bite = false;
    }
    advance_unhappy_mood(cx, &mut posture);
    advance_sneeze_fit(cx, &mut posture);
    if posture.is_rolling() {
        handle_roll(cx, &mut posture);
    } else {
        posture.roll_counter = 0;
    }
    if posture.is_sitting() {
        cx.base_mut().pitch = 0.0;
    }
    update_sit_amount(&mut posture);
    handle_eating(cx, &mut posture);
    update_on_back_animation(&mut posture);
    update_roll_amount(&mut posture);
    update(cx, |stored| *stored = posture);
}

/// `updateSitAmount`: ease up 0.15, down 0.19.
fn update_sit_amount(data: &mut PandaData) {
    data.sit_amount_o = data.sit_amount;
    if data.is_sitting() {
        data.sit_amount = (data.sit_amount + 0.15).min(1.0);
    } else {
        data.sit_amount = (data.sit_amount - 0.19).max(0.0);
    }
}

/// `updateOnBackAnimation`.
fn update_on_back_animation(data: &mut PandaData) {
    data.on_back_amount_o = data.on_back_amount;
    if data.is_on_back() {
        data.on_back_amount = (data.on_back_amount + 0.15).min(1.0);
    } else {
        data.on_back_amount = (data.on_back_amount - 0.19).max(0.0);
    }
}

/// `updateRollAmount`.
fn update_roll_amount(data: &mut PandaData) {
    data.roll_amount_o = data.roll_amount;
    if data.is_rolling() {
        data.roll_amount = (data.roll_amount + 0.15).min(1.0);
    } else {
        data.roll_amount = (data.roll_amount - 0.19).max(0.0);
    }
}

/// The roll counter and its motion: a 0.27 push at the start and at the
/// quarter steps.
fn handle_roll(cx: &mut MobCtx<'_>, data: &mut PandaData) {
    advance_tumble_cycle(cx, data);
}

/// The opening push: from the facing yaw, babies get half the adult shove. Each
/// float product is widened to double before it joins the current motion, and
/// the stored delta carries the sideways part for the gliding steps.
fn opening_tumble_push(cx: &mut MobCtx<'_>, posture: &mut PandaData, current_motion: Vec3) {
    let facing_angle = cx.base().yaw * (std::f32::consts::PI / 180.0);
    let shove = if cx.mob().is_baby() { 0.1_f32 } else { 0.2 };
    let sine_side = crate::util::mth::sin(facing_angle);
    let cosine_side = crate::util::mth::cos(facing_angle);
    #[allow(clippy::cast_lossless, reason = "the float products widen to double")]
    let glide_delta = Vec3::new(
        current_motion.x + f64::from(-sine_side * shove),
        0.0,
        current_motion.z + f64::from(cosine_side * shove),
    );
    posture.roll_delta = glide_delta;
    cx.base_mut().motion = Vec3::new(glide_delta.x, glide_delta.y + 0.27, glide_delta.z);
}

/// One roll step: the counter advances first and ends the roll past the last
/// step, then the step sets the motion — counter 1 opens with the yaw push,
/// counters 7, 15 and 23 hop (sideways stops; the rise is 0.27 on the ground or
/// the existing vertical motion in the air), and every other step glides on the
/// stored delta.
fn advance_tumble_cycle(cx: &mut MobCtx<'_>, posture: &mut PandaData) {
    posture.roll_counter += 1;
    if posture.roll_counter > TOTAL_ROLL_STEPS {
        posture.roll(false);
        return;
    }
    let current_motion = cx.base().motion;
    match posture.roll_counter {
        1 => opening_tumble_push(cx, posture, current_motion),
        7 | 15 | 23 => {
            let rise = if cx.base().on_ground {
                0.27
            } else {
                current_motion.y
            };
            cx.base_mut().motion = Vec3::new(0.0, rise, 0.0);
        }
        _ => {
            cx.base_mut().motion =
                Vec3::new(posture.roll_delta.x, current_motion.y, posture.roll_delta.z);
        }
    }
}

/// One meal step: starts eating while sitting with a snack, ends it, and
/// clears a from-ground snack past counter 100. The hand snack and the
/// storm-scared flag are snapshotted first; then the start is settled, and
/// while eating the particle draws and the finish roll run, with the counter
/// advancing only when the meal did not finish.
fn handle_eating(cx: &mut MobCtx<'_>, posture: &mut PandaData) {
    let snack_in_hand = cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).clone();
    let storm_scared = posture.is_worried() && cx.environment().thundering;
    decide_meal_start(cx, posture, &snack_in_hand, storm_scared);
    if posture.is_eating() {
        add_eating_particles(cx, posture);
        if !attempt_meal_finish(cx, posture, &snack_in_hand) {
            posture.eat_counter += 1;
        }
    }
}

/// What the meal-start decision comes to.
enum MealStart {
    RollForBegin,
    EndMeal,
    HoldMeal,
}

/// Classify the start from the snapshot: ready to roll for a first bite, the
/// meal plainly off (no snack or no seat), or simply holding what it has.
fn classify_meal_start(posture: &PandaData, snack: &ItemStack, storm_scared: bool) -> MealStart {
    if !posture.is_eating() && posture.is_sitting() && !storm_scared && !snack.is_empty() {
        MealStart::RollForBegin
    } else if snack.is_empty() || !posture.is_sitting() {
        MealStart::EndMeal
    } else {
        MealStart::HoldMeal
    }
}

/// Maybe begin the meal. The 1-in-80 draw is spent only on the roll branch,
/// where every other condition already holds.
fn decide_meal_start(
    cx: &mut MobCtx<'_>,
    posture: &mut PandaData,
    snack: &ItemStack,
    storm_scared: bool,
) {
    match classify_meal_start(posture, snack, storm_scared) {
        MealStart::RollForBegin => {
            if cx.e().next_int(80) == 1 {
                posture.eat(true);
            }
        }
        MealStart::EndMeal => posture.eat(false),
        MealStart::HoldMeal => {}
    }
}

/// The finish roll, drawn only past counter 80: a hit ends the meal, and past
/// counter 100 a from-ground snack is also cleared with the panda standing up.
/// A hit counter is not incremented afterwards.
fn attempt_meal_finish(cx: &mut MobCtx<'_>, posture: &mut PandaData, snack: &ItemStack) -> bool {
    let finish_roll_hits = posture.eat_counter > 80 && cx.e().next_int(20) == 1;
    if !finish_roll_hits {
        return false;
    }
    if posture.eat_counter > 100 && item_tagged(snack.item(), "minecraft:panda_eats_from_ground") {
        // A from-ground snack is finished with: out of the hand, and the panda
        // stands up with it.
        set_hand(cx, ItemStack::EMPTY);
        cx.game_event(GameEvent::EAT);
        posture.sit(false);
    }
    posture.eat(false);
    true
}

/// `addEatingParticles`: the eat sound every fifth counter tick, its draws kept (the six
/// particle velocities and positions are drawn but have no world effect here).
#[allow(
    clippy::cast_precision_loss,
    reason = "a draw of 0 or 1 widened to float, as vanilla's int-to-float"
)]
fn add_eating_particles(cx: &mut MobCtx<'_>, data: &PandaData) {
    if data.eat_counter % EAT_TICK_INTERVAL != 0 {
        return;
    }
    let half = 0.5;
    let volume = half + half * cx.e().next_int(2) as f32;
    let a = cx.e().next_float();
    let b = cx.e().next_float();
    play(
        cx,
        "minecraft:entity.panda.eat",
        volume,
        (a - b) * 0.2 + 1.0,
    );
    if cx
        .mob()
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .is_empty()
    {
        return;
    }
    for _ in 0..6 {
        // The velocity's three floats and the position's three floats.
        for _ in 0..6 {
            let _ = cx.e().next_float();
        }
    }
}

/// `afterSneeze`: the sneeze sound, nearby adult pandas on the ground jump, and the sneeze
/// gift table drops.
pub fn after_sneeze(cx: &mut MobCtx<'_>) {
    play(cx, "minecraft:entity.panda.sneeze", 1.0, 1.0);
    let area = crate::entity::ai::goal::target::inflate(cx.base().bounding_box(), 10.0, 10.0, 10.0);
    let panda_type = cx.type_id();
    let me = cx.id;
    let ids: Vec<i32> = cx
        .living_in(&area, &mut |facts| {
            !facts.baby
                && facts.type_id == panda_type
                && facts.entity != crate::entity::EntityRef::Stored(me)
        })
        .into_iter()
        .filter_map(|facts| match facts.entity {
            crate::entity::EntityRef::Stored(id) => Some(id),
            crate::entity::EntityRef::Player(_) => None,
        })
        .collect();
    for id in ids {
        let can = {
            let Some(entity) = cx.world.context_ref().entities.get(id) else {
                continue;
            };
            entity.base.on_ground
                && !entity.base.physics.in_water
                && stored_can_perform_action(cx.world.as_dyn(), id)
        };
        if can
            && let Some(entity) = cx.world.context().entities.get_mut(id)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.mob.body.jumping = true;
        }
    }
    if cx.rules().mob_drops {
        super::chicken::drop_gift(cx, "minecraft:gameplay/panda_sneeze", None);
    }
}

/// `getBreedOffspring`: the child (its constructor draws from E), then its genes from the
/// shared random and its attributes.
pub fn get_breed_offspring(cx: &mut MobCtx<'_>, partner: i32) -> BreedOffspring {
    let own = match data(&cx.mob().species) {
        Some(data) => (data.main_gene, data.hidden_gene),
        None => return BreedOffspring::Generic,
    };
    let theirs = cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
        .and_then(|kind| match kind {
            EntityKind::Mob(mob) => {
                data(&mob.species).map(|data| (data.main_gene, data.hidden_gene))
            }
            _ => None,
        });
    let type_id = cx.type_id();
    let pos = cx.base().pos;
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    let entity_random = cx.e();
    if let EntityKind::Mob(child_mob) = &mut child.kind {
        set_gene_from_parents(&mut SharedRandom(entity_random), child_mob, own, theirs);
        if let Species::Panda(child_data) = &child_mob.species {
            child_data.set_attributes(&mut child_mob.living.attributes);
            sync_data(type_id, child_data, &mut child.base.data);
        }
    }
    BreedOffspring::Child(Box::new(child))
}

/// The random a gene mix draws from, by role: the child's own random and each parent's.
/// Plank has one shared entity random (design D5), so the game's [`SharedRandom`] answers the
/// same stream for every role; the oracle's per-entity randoms are only reproducible in a
/// test with one random per role.
pub trait GeneRandom {
    /// The child's random.
    fn child(&mut self) -> &mut JavaRandom;
    /// The random of the parent at `index` (0 or 1).
    fn parent(&mut self, index: usize) -> &mut JavaRandom;
}

/// The one shared entity random answering every role.
pub struct SharedRandom<'a>(pub &'a mut JavaRandom);

impl GeneRandom for SharedRandom<'_> {
    fn child(&mut self) -> &mut JavaRandom {
        self.0
    }

    fn parent(&mut self, _index: usize) -> &mut JavaRandom {
        self.0
    }
}

/// The child's gene pair from its parents: one boolean picks which parent gives
/// the main gene and one which gives the hidden gene, each parent's pick another
/// boolean (from that parent's random), then the two 1-in-32 mutations of the
/// child's random.
pub fn set_gene_from_parents(
    streams: &mut dyn GeneRandom,
    child_mob: &mut Mob,
    first_pair: (Gene, Gene),
    second_pair: Option<(Gene, Gene)>,
) {
    mix_child_genes(streams, child_mob, first_pair, second_pair);
}

/// One parent's pick between its two genes, by one boolean from its random.
fn pick_one_from_pair(source: &mut JavaRandom, pair: (Gene, Gene)) -> Gene {
    if source.next_boolean() {
        pair.0
    } else {
        pair.1
    }
}

/// The opening pair before any mutation. Draw order matters: the branch boolean
/// is already spent by the caller, then the main side draws before the hidden
/// side in every row, and a fresh gene is drawn only where a parent is absent,
/// exactly where its place in the pair puts it in the stream.
fn draw_initial_pair(
    streams: &mut dyn GeneRandom,
    branch_flag: bool,
    first_pair: (Gene, Gene),
    second_pair: Option<(Gene, Gene)>,
) -> (Gene, Gene) {
    match (second_pair, branch_flag) {
        (None, true) => {
            let chosen = pick_one_from_pair(streams.parent(0), first_pair);
            (chosen, Gene::from_draw(streams.child().next_int(16)))
        }
        (None, false) => {
            let fresh = Gene::from_draw(streams.child().next_int(16));
            (fresh, pick_one_from_pair(streams.parent(0), first_pair))
        }
        (Some(other_pair), true) => (
            pick_one_from_pair(streams.parent(0), first_pair),
            pick_one_from_pair(streams.parent(1), other_pair),
        ),
        (Some(other_pair), false) => (
            pick_one_from_pair(streams.parent(1), other_pair),
            pick_one_from_pair(streams.parent(0), first_pair),
        ),
    }
}

/// A 1-in-32 roll from the child's random: only a zero redraws the gene, with a
/// fresh draw, and the roll is spent either way.
fn maybe_redraw_after_mutation_roll(child_stream: &mut JavaRandom, current: Gene) -> Gene {
    if child_stream.next_int(32) == 0 {
        Gene::from_draw(child_stream.next_int(16))
    } else {
        current
    }
}

/// Mix the child's pair: the branch boolean first, then the opening pair, then
/// the main mutation roll before the hidden one, and the result written in.
fn mix_child_genes(
    streams: &mut dyn GeneRandom,
    child_mob: &mut Mob,
    first_pair: (Gene, Gene),
    second_pair: Option<(Gene, Gene)>,
) {
    let branch_flag = streams.child().next_boolean();
    let (mut leading_gene, mut trailing_gene) =
        draw_initial_pair(streams, branch_flag, first_pair, second_pair);
    leading_gene = maybe_redraw_after_mutation_roll(streams.child(), leading_gene);
    trailing_gene = maybe_redraw_after_mutation_roll(streams.child(), trailing_gene);
    if let Species::Panda(child_posture) = &mut child_mob.species {
        child_posture.main_gene = leading_gene;
        child_posture.hidden_gene = trailing_gene;
    }
}

/// `Panda.canBeLeashed`: false (see [`super::super::leash`]).
pub const CAN_BE_LEASHED: bool = false;

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["MainGene", "HiddenGene"];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &PandaData, synched: &mut SynchedData) {
    for (name, value) in [
        ("UNHAPPY_COUNTER", DataValue::Int(data.unhappy_counter)),
        ("SNEEZE_COUNTER", DataValue::Int(data.sneeze_counter)),
        ("EAT_COUNTER", DataValue::Int(data.eat_counter)),
        (
            "MAIN_GENE_ID",
            DataValue::Byte(u8::try_from(data.main_gene.id()).unwrap_or(0)),
        ),
        (
            "HIDDEN_GENE_ID",
            DataValue::Byte(u8::try_from(data.hidden_gene.id()).unwrap_or(0)),
        ),
        ("DATA_ID_FLAGS", DataValue::Byte(data.flags)),
    ] {
        if let Some(slot) = index(type_id, name) {
            synched.set_typed(type_id, slot, value);
        }
    }
}

/// `setSitting` in the stored entity `id` (the hurt hook's `sit(false)`).
fn sit_in_world(world: &mut dyn BlockWorld, id: i32, value: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    let data = match &mut entity.kind {
        EntityKind::Mob(mob) => match data_mut(&mut mob.species) {
            Some(data) => {
                data.sit(value);
                data.clone()
            }
            None => return,
        },
        _ => return,
    };
    sync_data(type_id, &data, &mut entity.base.data);
}

/// The panda's hooks: PN overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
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
        reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        _l: &mut dyn RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        tick(cx);
    }

    fn before_hurt(
        &self,
        world: &mut dyn BlockWorld,
        id: i32,
        _source: &crate::living::damage::DamageSource,
        _amount: f32,
    ) -> Option<crate::living::damage::HurtOutcome> {
        sit_in_world(world, id, false);
        None
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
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

    fn get_breed_offspring(&self, cx: &mut MobCtx<'_>, partner: i32) -> BreedOffspring {
        get_breed_offspring(cx, partner)
    }

    fn move_control_tick(
        &self,
        cx: &mut MobCtx<'_>,
        _moves: &mut crate::entity::ai::control::MoveControl,
        _jump: &mut crate::entity::ai::control::JumpControl,
        _nav_done: bool,
    ) -> bool {
        // `PandaMoveControl.tick`: only a panda that can perform an action moves.
        !can_perform_action(cx)
    }
}

#[cfg(test)]
mod tests;
