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
//! **Spawn** (`Hooks::finalize`): the wolf variant is picked by spawn-condition priority
//! from the level random `L` (one bounded draw even for a single survivor), then the sound
//! variant uniformly from `L`, then the ageable part with the pack group data
//! (`shouldSpawnBaby` false: no baby roll) and `Mob`'s part.
//!
//! **Interaction** ([`interact`]): the wolf's own items (bone taming, collar dye, meat
//! healing) and the sitting toggle of an owned wolf.
//!
//! Out of scope here: the shared tame goals (`ai/goal/tame.rs`), anger, armour, breeding and
//! the oracle digest lines.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::super::anger::{self, NeutralAnger};
use super::super::pickup::set_item_slot;
use super::super::species::{
    CLASSIC, DEFAULT_COLLAR, PALE, Species, WOLF_SOUND_VARIANTS, WOLF_VARIANTS,
};
use super::super::tame::TameData;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::{BreedGoal, PanicGoal};
use crate::entity::ai::goal::combat::{LeapAtTargetGoal, MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{
    AvoidEntityGoal, AvoidPredicate, FloatGoal, RandomStrollGoal,
};
use crate::entity::ai::goal::tame::{
    BegGoal, FollowOwnerGoal, NonTameRandomTargetGoal, OwnerHurtByTargetGoal, OwnerHurtTargetGoal,
    SitWhenOrderedToGoal,
};
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::hooks::TargetReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::world::game_event::GameEvent;

/// `Wolf.getMaxHeadXRot` in the sitting pose.
pub const SITTING_MAX_HEAD_X_ROT: f32 = 20.0;

/// `Wolf`'s fields: the tamable base, the sitting pose, the anger, the collar and the two
/// variants.
#[derive(Debug, Clone, PartialEq)]
pub struct WolfData {
    /// `TamableAnimal`: `Owner` and `Sitting` (the ordered-to-sit flag).
    pub tame: TameData,
    /// `setInSittingPose`: the synched sitting pose (not saved; read from `Sitting`).
    pub sitting_pose: bool,
    /// `NeutralMob`: the persistent anger.
    pub anger: NeutralAnger,
    /// `CollarColor`: the dye id (0 to 15; red 14 by default).
    pub collar: u8,
    /// The `minecraft:wolf_variant` key (`pale` by default).
    pub variant: &'static str,
    /// The `minecraft:wolf_sound_variant` key (`classic` by default).
    pub sound_variant: &'static str,
    /// `isWet` (not saved).
    pub is_wet: bool,
    /// `isShaking` (not saved).
    pub is_shaking: bool,
    /// `shakeAnim` (not saved).
    pub shake_anim: f32,
    /// `shakeAnimO` (not saved).
    pub shake_anim_o: f32,
}

impl Default for WolfData {
    fn default() -> Self {
        Self {
            tame: TameData::default(),
            sitting_pose: false,
            // A fresh mob is not angry: the synched anger end time's default is -1.
            anger: NeutralAnger {
                end_time: -1,
                ..NeutralAnger::default()
            },
            collar: DEFAULT_COLLAR,
            variant: PALE,
            sound_variant: CLASSIC,
            is_wet: false,
            is_shaking: false,
            shake_anim: 0.0,
            shake_anim_o: 0.0,
        }
    }
}

impl WolfData {
    /// `readAdditionalSaveData`: the tamable base, then `variant`, `CollarColor` and
    /// `sound_variant` (the last only when the registry holds it).
    pub fn load(&mut self, nbt: &Compound) {
        self.tame.load(nbt);
        // `readAdditionalSaveData` ends with `setInSittingPose(orderedToSit)`.
        self.sitting_pose = self.tame.sitting;
        read_variant(nbt, "variant", WOLF_VARIANTS, &mut self.variant);
        // `DyeColor.byId`: an id outside 0..15 is the first colour (white).
        self.collar = match nbt.byte("CollarColor") {
            Some(id) => match id.to_ne_bytes()[0] {
                color if color < 16 => color,
                _ => 0,
            },
            None => DEFAULT_COLLAR,
        };
        self.anger.load(nbt);
        read_variant(
            nbt,
            "sound_variant",
            WOLF_SOUND_VARIANTS,
            &mut self.sound_variant,
        );
    }

    /// `addAdditionalSaveData`: the tamable base, then `CollarColor`, `variant`, the
    /// persistent anger and `sound_variant` in the source order.
    pub fn save(&self, out: &mut Compound) {
        self.tame.save(out);
        out.insert("CollarColor", Tag::Byte(self.collar.cast_signed()));
        out.insert("variant", Tag::String(self.variant.to_owned()));
        self.anger.save(out);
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
    fn experience_reward(&self, cx: &mut crate::entity::mob::MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn can_mate(&self, cx: &MobCtx<'_>, partner: i32) -> bool {
        mate_allowed(cx, partner)
    }

    fn constructor_draws(&self, ai: &mut MobAi, _e: &mut crate::util::java_random::JavaRandom) {
        // `Wolf`'s constructor: powder snow is impassable (no draw).
        ai.navigation
            .set_malus(crate::entity::ai::path::types::PathType::PowderSnow, -1.0);
        ai.navigation.set_malus(
            crate::entity::ai::path::types::PathType::OnTopOfPowderSnow,
            -1.0,
        );
    }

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

    fn pre_ai_step(&self, cx: &mut MobCtx<'_>) {
        anger::tick_initial(cx);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        // `Wolf.aiStep`: the persistent anger update runs first on the server
        // (it may draw), then the wet shake gets its start.
        anger::update_persistent_anger(cx, true);
        // Only a wet, not-yet-shaking wolf standing on the ground starts to shake.
        let Some(wolf) = wolf_data(cx) else {
            return;
        };
        if !(wolf.is_wet && !wolf.is_shaking && cx.base().on_ground) {
            return;
        }
        set_wolf_fields(cx, |wolf| {
            wolf.is_shaking = true;
            wolf.shake_anim = 0.0;
            wolf.shake_anim_o = 0.0;
        });
        cx.entity_event(8);
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        post_tick(cx);
    }

    fn before_hurt(
        &self,
        world: &mut dyn crate::world::BlockWorld,
        id: i32,
        _source: &crate::living::damage::DamageSource,
        _amount: f32,
    ) -> Option<crate::living::damage::HurtOutcome> {
        // `Wolf.hurtServer`: a hurt wolf stands up (the ordered flag is cleared before the
        // hurt; the sit goal clears the pose).
        let entity = world.context().entities.get_mut(id)?;
        let type_id = entity.base.type_id;
        let cleared = if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
            && let Species::Wolf(wolf) = &mut mob.species
            && wolf.tame.sitting
        {
            wolf.tame.sitting = false;
            Some(wolf.clone())
        } else {
            None
        };
        if let Some(wolf) = cleared {
            sync_data(type_id, &wolf, &mut entity.base.data);
        }
        None
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        get_breed_offspring(cx, partner)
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
    "anger_end_time",
    "angry_at",
    "AngerTime",
    "sound_variant",
];

/// Writes a wolf's synched values into `data`: the tamable flags, the collar, the anger end
/// time, the variant and the sound variant (registry holder ids); defaults stay unset.
pub fn sync_data(type_id: i32, wolf: &WolfData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_FLAGS_ID") {
        let flags = u8::from(wolf.sitting_pose) | (u8::from(wolf.tame.tame) << 2);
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
    if let Some(slot) = index(type_id, "DATA_ANGER_END_TIME") {
        // A fresh anger state is 0; the slot's default is -1 and only a future end time is
        // angry, so anything not positive stays unset.
        if wolf.anger.end_time <= 0 {
            data.reset(slot);
        } else {
            // A LONG serializer: eight big-endian bytes.
            data.set(
                slot,
                DataValue::Encoded(wolf.anger.end_time.to_be_bytes().to_vec()),
            );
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
    crate::blocks::families::state::in_static_tag(
        world.state(below),
        "minecraft:wolves_spawnable_on",
    ) && (matches!(reason, crate::hooks::SpawnReason::TrialSpawner)
        || crate::world::light::raw_brightness(world, pos, 0) > 8)
}

/// The held armour into the empty body slot, a guaranteed drop.
fn equip_armor(cx: &mut MobCtx<'_>, player: i32, hand: Hand) {
    let armor = cx.take_held(player, hand);
    set_item_slot(cx, EquipmentSlot::Body, &ItemStack::EMPTY, armor);
    cx.mob_mut().mob.drop_chances.set(EquipmentSlot::Body, 2.0);
}

/// One repair item used up: an eighth of the armour's durability back, and the sound.
fn repair_armor(cx: &mut MobCtx<'_>, body: &ItemStack) {
    cx.shrink_held();
    let unit = body.max_damage().unwrap_or(0) / 8;
    let mut armor = body.clone();
    armor.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::ComponentValue::Int((armor.damage() - unit).max(0)),
    );
    cx.mob_mut().mob.equipment.set(EquipmentSlot::Body, armor);
    // `this.playSound(SoundEvents.WOLF_ARMOR_REPAIR)`: at the wolf, unit volume and pitch,
    // nothing for a silent wolf.
    if let Some(sound) = super::super::sounds::sound_id("minecraft:item.wolf_armor.repair") {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// `Wolf.mobInteract`: see the module documentation.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    use crate::interaction::use_on::SwingSource;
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
            cx.use_player_item();
            let heal = 2.0 * nutrition(item);
            let health = cx.mob().living.health;
            cx.mob_mut().living.health = (health + heal).min(max);
            // `Animal.playEatingSound` is empty and `Wolf` does not override it, and
            // neither the consumed item nor its use plays a sound here: no sound.
            return InteractionResult::Success(SwingSource::Client);
        }
        let body = cx.mob().mob.equipment.get(EquipmentSlot::Body).clone();
        // Wolf armour: equip into an empty body slot, or repair a damaged one while sitting.
        if body.is_empty()
            && owned
            && !cx.mob().is_baby()
            && crate::menu::slot::is_equippable_on(
                &cx.held_stack(player, hand),
                EquipmentSlot::Body,
                cx.type_id(),
            )
        {
            equip_armor(cx, player, hand);
            return InteractionResult::Success(SwingSource::Client);
        }
        if wolf.sitting_pose
            && owned
            && !body.is_empty()
            && body.damage() > 0
            && item_tagged(item, "minecraft:repairs_wolf_armor")
        {
            repair_armor(cx, &body);
            return InteractionResult::Success(SwingSource::Client);
        }
        // Shears take a shearable body item off in the generic equipment path, ahead of
        // this interaction (for the owner only); nothing of it is modelled here.
        if !item_tagged(item, "minecraft:wolf_collar_dyes") || !owned {
            // `super.mobInteract`: the animal's breeding, before the sitting toggle.
            let bred = super::super::breeding::interact(cx, player, hand);
            if bred.consumes_action() {
                return bred;
            }
            if owned {
                return toggle_sitting(cx, wolf);
            }
            return bred;
        }
        let color = super::sheep::dye_of(item).unwrap_or(DEFAULT_COLLAR);
        if color != wolf.collar {
            cx.consume_held();
            play_dye_sound(cx, player);
            wolf.collar = color;
            set_wolf_data(cx, &wolf);
            return InteractionResult::Success(SwingSource::Client);
        }
        // 26.4: a dye of the collar's own colour falls through to the sitting toggle.
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            let bred = super::super::breeding::interact(cx, player, hand);
            if bred.consumes_action() {
                return bred;
            }
            if owned {
                return toggle_sitting(cx, wolf);
            }
            return bred;
        }
        return InteractionResult::Pass;
    }
    // Untamed: a bone tames one in three (the server side only).
    if item.name() != "minecraft:bone" || anger::is_angry(cx) {
        return InteractionResult::Pass;
    }
    cx.consume_held();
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
        apply_taming_side_effects(cx);
        let fact = super::super::tame::fact_of_cx(cx);
        cx.world.context().award.tamed_animal(player, &fact);
        stop_navigation(cx);
        cx.set_target(None, TargetReason::Unknown);
        cx.entity_event(7);
    } else {
        cx.entity_event(6);
    }
    InteractionResult::Success(SwingSource::Server)
}

/// The 26.4 collar-dye sound, `level.playSound(player, this, DYE_USE, PLAYERS)`: everyone but
/// the player hears it. 26.3 recolours silently.
fn play_dye_sound(cx: &mut MobCtx<'_>, player: i32) {
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        return;
    }
    let Some(sound) = super::super::sounds::sound_id("minecraft:item.dye.use") else {
        return;
    };
    let pos = cx.base().pos;
    cx.world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::Sound {
            sound,
            source: crate::world::events::SoundSource::Players,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: Some(player),
        });
}

/// The sitting toggle of a tamed, owned wolf (`setOrderedToSit(!isOrderedToSit)` and the
/// navigation, jumping and target resets).
fn toggle_sitting(cx: &mut MobCtx<'_>, mut wolf: WolfData) -> InteractionResult {
    // Only the order changes; the sit goal changes the shown pose.
    wolf.tame.sitting = !wolf.tame.sitting;
    set_wolf_data(cx, &wolf);
    cx.mob_mut().mob.body.jumping = false;
    stop_navigation(cx);
    cx.set_target(None, TargetReason::Unknown);
    // `SUCCESS.withoutItem`: the toggle does not use the hand item.
    InteractionResult::SuccessWithoutItem(crate::interaction::use_on::SwingSource::Client)
}

/// `TamableAnimal.readAdditionalSaveData`: a wolf without an owner runs `setTame(false,
/// true)`, whose side effect is a `max_health` base of 8. A name string is an old owner the
/// official server may still resolve, so it is left alone.
pub fn after_load(mob: &mut Mob) {
    if let Species::Wolf(wolf) = &mob.species
        && wolf.tame.owner.is_none()
        && !matches!(wolf.tame.raw_owner(), Some(Tag::String(_)))
    {
        mob.living.attributes.set_base("minecraft:max_health", 8.0);
        mob.living.health = mob.living.health.min(mob.living.max_health());
    }
}

/// `applyTamingSideEffects`: a tamed wolf has 40 max health and full health.
fn apply_taming_side_effects(cx: &mut MobCtx<'_>) {
    cx.mob_mut()
        .living
        .attributes
        .set_base("minecraft:max_health", 40.0);
    cx.mob_mut().living.health = 40.0;
}

/// `registerGoals` in insertion order.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(1, GoalKind::Panic(PanicGoal::new(1.5).environmental()));
    goals.add(2, GoalKind::SitWhenOrderedTo(SitWhenOrderedToGoal::new()));
    goals.add(
        3,
        GoalKind::AvoidEntity(
            AvoidEntityGoal::new(EntityClass::Llama, 24.0, 1.5, 1.5)
                .with_predicate(AvoidPredicate::WolfLlama),
        ),
    );
    goals.add(4, GoalKind::LeapAtTarget(LeapAtTargetGoal::new(0.4)));
    goals.add(
        5,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, true)),
    );
    goals.add(
        6,
        GoalKind::FollowOwner(FollowOwnerGoal::new(1.0, 10.0, 2.0)),
    );
    goals.add(7, GoalKind::Breed(BreedGoal::new(1.0)));
    goals.add(
        8,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    goals.add(9, GoalKind::Beg(BegGoal::new(8.0)));
    goals.add(
        10,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        10,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let _ = type_id;
    let targets = &mut ai.targets;
    targets.add(1, GoalKind::OwnerHurtBy(OwnerHurtByTargetGoal::new()));
    targets.add(2, GoalKind::OwnerHurt(OwnerHurtTargetGoal::new()));
    targets.add(
        3,
        GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new()).alert_others(Vec::new())),
    );
    targets.add(
        4,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Player,
            10,
            true,
            false,
            TargetSelector::AngryAt,
        )),
    );
    targets.add(
        5,
        GoalKind::NonTameRandomTarget(NonTameRandomTargetGoal::new(
            EntityClass::Mob,
            false,
            TargetSelector::WolfPrey,
        )),
    );
    targets.add(
        6,
        GoalKind::NonTameRandomTarget(NonTameRandomTargetGoal::new(
            EntityClass::Turtle,
            false,
            TargetSelector::TurtleBabyOnLand,
        )),
    );
    targets.add(
        7,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::AbstractSkeleton,
            false,
        )),
    );
    targets.add(
        8,
        GoalKind::ResetUniversalAnger(anger::ResetUniversalAngerGoal::new(true)),
    );
}

/// `Wolf.getBreedOffspring`: a wolf child with a parent's variant, the tamed parent's owner
/// and a mixed collar, and a random sound variant.
pub fn get_breed_offspring(
    cx: &mut MobCtx<'_>,
    partner: i32,
) -> super::super::breeding::BreedOffspring {
    use super::super::breeding::BreedOffspring;
    let Some(own) = wolf_data(cx) else {
        return BreedOffspring::Generic;
    };
    let partner_wolf = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
    {
        Some(crate::entity::EntityKind::Mob(mob)) => match &mob.species {
            Species::Wolf(data) => Some(data.clone()),
            _ => None,
        },
        _ => None,
    };
    let Some(partner_wolf) = partner_wolf else {
        return BreedOffspring::Generic;
    };
    let type_id = cx.type_id();
    let pos = cx.base().pos;
    // The parent entity random's draws first, in vanilla's order (the child constructor draws
    // from its own random there, ours from the shared `E` after them): the variant boolean,
    // the collar mix from `L` when the first parent is tame, then the sound variant.
    let variant = if cx.e().next_boolean() {
        own.variant
    } else {
        partner_wolf.variant
    };
    let collar = own
        .tame
        .tame
        .then(|| super::sheep::mixed_color(own.collar, partner_wolf.collar, cx.l()));
    let bound = i32::try_from(WOLF_SOUND_VARIANTS.len()).unwrap_or(1);
    let sound = WOLF_SOUND_VARIANTS[usize::try_from(cx.e().next_int(bound)).unwrap_or(0)];
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    if let crate::entity::EntityKind::Mob(child_mob) = &mut child.kind
        && let Species::Wolf(child_wolf) = &mut child_mob.species
    {
        child_wolf.variant = variant;
        if let Some(collar) = collar {
            child_wolf.collar = collar;
        }
        if own.tame.tame {
            child_wolf.tame.set_owner(own.tame.owner);
            child_wolf.tame.tame = true;
            // `setTame(true, true)` applies the taming side effects.
            child_mob
                .living
                .attributes
                .set_base("minecraft:max_health", 40.0);
            child_mob.living.health = 40.0;
        }
        child_wolf.sound_variant = sound;
    }
    BreedOffspring::Child(Box::new(child))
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
    growl: Option<u32>,
    pant: Option<u32>,
    whine: Option<u32>,
}

/// The sound event names of a wolf sound variant (`adult_sounds` or `baby_sounds`), parsed
/// once from the generated registry data.
fn sound_names(variant: &str, baby: bool) -> SoundNames {
    use plank_data::game_data::PerVersion;
    static CACHE: PerVersion<Vec<(&'static str, SoundNames, SoundNames)>> = PerVersion::new();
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
                        growl: get("growl_sound"),
                        pant: get("pant_sound"),
                        whine: get("whine_sound"),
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

/// The wolf facts `Wolf.getAmbientSound` reads before its draw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WolfAmbient {
    /// `isAngry`: a future anger end time.
    pub angry: bool,
    /// `isTame`.
    pub tame: bool,
    /// `getHealth`.
    pub health: f32,
    /// `isBaby`.
    pub baby: bool,
    /// The sound variant key.
    pub sound_variant: &'static str,
}

/// The facts of `Wolf.getAmbientSound` for a wolf, `None` for another mob.
pub fn ambient_facts(mob: &Mob, game_time: i64) -> Option<WolfAmbient> {
    let wolf = wolf_data_of(mob)?;
    Some(WolfAmbient {
        angry: wolf.anger.end_time > 0 && wolf.anger.end_time - game_time > 0,
        tame: wolf.tame.tame,
        health: mob.living.health,
        baby: mob.is_baby(),
        sound_variant: wolf.sound_variant,
    })
}

/// `Wolf.getAmbientSound`: the growl while angry (no draw), else one `E.nextInt(3)`: the whine
/// for a tamed wolf below 20 health, the pant, or the ambient sound.
pub fn ambient_sound(
    wolf: WolfAmbient,
    e: &mut crate::util::java_random::JavaRandom,
) -> Option<u32> {
    let voices = sound_names(wolf.sound_variant, wolf.baby);
    if wolf.angry {
        return voices.growl;
    }
    // One bounded draw decides the conversational sounds: a zero draw is a whine
    // from a hurt tame wolf and a pant from any other wolf; the rest is ambient.
    let drawn = e.next_int(3);
    let hurt_and_tame = wolf.tame && wolf.health < 20.0;
    match (drawn == 0, hurt_and_tame) {
        (true, true) => voices.whine,
        (true, false) => voices.pant,
        (false, _) => voices.ambient,
    }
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

/// `Wolf.canMate(partner)`'s kind part: only a tamed wolf mates, only with a tamed
/// partner, and never with a sitting partner (`wolf.isInSittingPose() ? false : ...`).
pub fn mate_allowed(cx: &MobCtx<'_>, partner: i32) -> bool {
    // Only a tame wolf mates at all; anything else is refused before the
    // partner is even looked up.
    if wolf_data(cx).is_none_or(|wolf| !wolf.tame.tame) {
        return false;
    }
    // The partner must be found in the world as a tame wolf that is not sitting.
    let partner_wolf =
        cx.world
            .context_ref()
            .entities
            .get(partner)
            .and_then(|entity| match &entity.kind {
                crate::entity::EntityKind::Mob(partner) => wolf_data_of(partner),
                _ => None,
            });
    partner_wolf.is_some_and(|partner| partner.tame.tame && !partner.sitting_pose)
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

/// `Wolf.getTailAngle`: angry, tame (by its health ratio) or wild.
pub fn tail_angle(cx: &MobCtx<'_>) -> f32 {
    /// `Wolf.DEFAULT_TAIL_ANGLE`: π/5.
    const RESTING: f32 = std::f32::consts::PI / 5.0;
    /// How the tail is carried: raised in anger, scaled by a tame wolf's health,
    /// or resting.
    enum TailPosture {
        Angry,
        Tame(f32),
        Resting,
    }
    // Anger outranks tameness: an angry wolf's posture never reaches the
    // health fraction, however tame it is.
    let tame_wolf = wolf_data(cx).filter(|wolf| wolf.tame.tame);
    let posture = match (anger::is_angry(cx), tame_wolf) {
        (true, _) => TailPosture::Angry,
        (false, Some(_)) => {
            let living = &cx.mob().living;
            TailPosture::Tame((living.max_health() - living.health) / living.max_health())
        }
        (false, None) => TailPosture::Resting,
    };
    match posture {
        TailPosture::Angry => 1.539_380_4,
        TailPosture::Tame(fraction) => (0.55 - fraction * 0.4) * std::f32::consts::PI,
        TailPosture::Resting => RESTING,
    }
}

/// `Wolf.tick`'s tail: the wet shake's animation, sound and end.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() {
        return;
    }
    let wet = in_water_or_rain(cx);
    let Some(mut wolf) = wolf_data(cx) else {
        return;
    };
    if wet {
        wolf.is_wet = true;
        if wolf.is_shaking {
            // The client's cancel: event 56.
            cx.entity_event(56);
            wolf.is_shaking = false;
            wolf.shake_anim = 0.0;
            wolf.shake_anim_o = 0.0;
        }
    } else if wolf.is_shaking {
        if wolf.shake_anim == 0.0 {
            // The shake sound's pitch: (E.nextFloat() − E.nextFloat()) × 0.2 + 1.
            let a = cx.e().next_float();
            let b = cx.e().next_float();
            let pitch = (a - b) * 0.2 + 1.0;
            if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.wolf.shake") {
                cx.sound(sound, 0.4, pitch);
            }
            cx.game_event(GameEvent::ENTITY_ACTION);
        }
        wolf.shake_anim_o = wolf.shake_anim;
        wolf.shake_anim += 0.05;
        if wolf.shake_anim_o >= 2.0 {
            wolf.is_wet = false;
            wolf.is_shaking = false;
            wolf.shake_anim_o = 0.0;
            wolf.shake_anim = 0.0;
        }
    }
    if let Some(stored) = wolf_of_mut(cx) {
        *stored = wolf;
    }
}

/// `Entity.isInWaterOrRain`: in water, or rain at the feet's block or the box top's block.
fn in_water_or_rain(cx: &MobCtx<'_>) -> bool {
    if cx.base().physics.in_water {
        return true;
    }
    let pos = cx.base().pos;
    let top = Vec3::new(pos.x, pos.y + f64::from(cx.base().height), pos.z);
    let feet = block_pos(pos);
    let top = block_pos(top);
    crate::world::weather::is_raining_at(cx.world.as_dyn(), feet)
        || crate::world::weather::is_raining_at(cx.world.as_dyn(), top)
}

/// The wolf fields of `cx`, mutable.
fn wolf_of_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut WolfData> {
    match &mut cx.mob_mut().species {
        Species::Wolf(data) => Some(data),
        _ => None,
    }
}

/// Changes the wolf fields of `cx` in place.
fn set_wolf_fields(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut WolfData)) {
    if let Some(wolf) = wolf_of_mut(cx) {
        f(wolf);
    }
}

/// `Wolf.canArmorAbsorb(source)` on the stored mob `id`: a wolf whose body item is wolf armor
/// and a source that does not bypass it. `None` when `id` is not a wolf.
fn armor_to_absorb(
    world: &dyn crate::world::BlockWorld,
    id: i32,
    source: &crate::living::damage::DamageSource,
) -> Option<ItemStack> {
    let entity = world.context_ref().entities.get(id)?;
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    if !matches!(mob.species, Species::Wolf(_)) {
        return None;
    }
    let armor = mob.mob.equipment.get(EquipmentSlot::Body).clone();
    if armor.item().name() != "minecraft:wolf_armor"
        || source.is_tagged("minecraft:bypasses_wolf_armor")
    {
        return None;
    }
    Some(armor)
}

/// Whether the wolf armor of the stored wolf `id` takes a hit from `source` instead of it.
pub fn armor_takes(
    world: &dyn crate::world::BlockWorld,
    id: i32,
    source: &crate::living::damage::DamageSource,
) -> bool {
    armor_to_absorb(world, id, source).is_some()
}

/// `Wolf.actuallyHurt`'s armor branch: the wolf armor takes the hit as durability instead of
/// the wolf. Returns whether it absorbed.
pub fn absorbs_hurt(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
    source: &crate::living::damage::DamageSource,
    damage: f32,
) -> bool {
    let Some(armor) = armor_to_absorb(world, id, source) else {
        return false;
    };
    let max = armor.max_damage().unwrap_or(0);
    // `Crackiness.WOLF_ARMOR.byDamage(...)` before and after `hurtAndBreak`: the crack cue
    // plays when the stage changes (an item that breaks is empty, which is `NONE`).
    let stage_before = crack_stage(armor.damage(), max);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.ceil of a small damage"
    )]
    let taken = damage.ceil() as i32;
    let left = (armor.damage() + taken).min(max);
    let stage_after = if left >= max {
        0
    } else {
        crack_stage(left, max)
    };
    let stack = if left >= max {
        ItemStack::EMPTY
    } else {
        let mut armor = armor;
        armor.set(
            plank_items::ComponentType::DAMAGE,
            plank_items::ComponentValue::Int(left),
        );
        armor
    };
    if let Some(entity) = world.context().entities.get_mut(id)
        && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
    {
        mob.mob.equipment.set(EquipmentSlot::Body, stack);
    }
    if stage_before != stage_after {
        play_sound(world, id, "minecraft:item.wolf_armor.crack");
        // `level.sendParticles(new ItemParticleOption(ParticleTypes.ITEM,
        // Items.ARMADILLO_SCUTE), getX(), getY() + 1.0, getZ(), 20, 0.2, 0.1, 0.2, 0.1)`.
        if let Some(scute) = plank_items::ItemId::from_name("minecraft:armadillo_scute") {
            let pos = world
                .context_ref()
                .entities
                .get(id)
                .map_or(Vec3::ZERO, |entity| entity.base.pos);
            world
                .context()
                .events
                .push(crate::world::events::WorldEvent::Particles {
                    particle: crate::world::events::Particle::Item(scute),
                    override_limiter: false,
                    always_show: false,
                    pos: [pos.x, pos.y + 1.0, pos.z],
                    dist: [0.2, 0.1, 0.2],
                    max_speed: [0.1, 0.1, 0.1],
                    count: 20,
                });
        }
    }
    true
}

/// `Crackiness.WOLF_ARMOR.byFraction` as an ordered value: the remaining durability fraction
/// against 0.95, 0.69 and 0.32 (`NONE`, `LOW`, `MEDIUM`, `HIGH`). A stack with no maximum
/// damage is not damageable and is `NONE`.
fn crack_stage(damage: i32, max: i32) -> u8 {
    if max <= 0 {
        return 0;
    }
    #[allow(clippy::cast_precision_loss, reason = "durability values are small")]
    let fraction = (max - damage) as f32 / max as f32;
    if fraction < 0.32 {
        return 3;
    }
    if fraction < 0.69 {
        return 2;
    }
    if fraction < 0.95 {
        return 1;
    }
    0
}

/// `Entity.playSound(sound)` at the mob `id`: unit volume and pitch in its category, nothing
/// for a silent mob.
fn play_sound(world: &mut dyn crate::world::BlockWorld, id: i32, name: &str) {
    let Some(sound) = super::super::sounds::sound_id(name) else {
        return;
    };
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if entity.base.silent {
        return;
    }
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let source = mob.sound_source();
    let pos = entity.base.pos;
    world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::Sound {
            sound,
            source,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

#[cfg(test)]
mod tests;
