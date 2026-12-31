//! `minecraft:fox` (M11d FO): the kind's state, codec, synched values, spawn variant,
//! prey targets, breeding and trust, mouth item and the per-tick fox rules.
//!
//! **Record.** [`FoxData`] holds the `Type` (red or snow), the two trusted entity slots
//! (`Trusted`, the synched `DATA_TRUSTED_ID_0/1`), the flag byte (sitting, crouching,
//! interested, pouncing, sleeping, faceplanted, defending), the eat counter and the two
//! animation amounts. The mouth item is the main-hand equipment.
//!
//! **Saved keys** ([`KEYS`]): `Trusted` (a list of UUID int arrays, always written),
//! `Sleeping`, `Type` ("red" or "snow"), `Sitting` and `Crouching`, after the base keys.
//!
//! **Synched values** ([`sync_data`]): `DATA_TYPE_ID` (int id, red 0), `DATA_FLAGS_ID` (the
//! flag byte) and the two trusted slots (optional living entity reference: a present byte
//! then the UUID's sixteen bytes); a value equal to its slot's default stays unset.
//!
//! **Spawn** (`Hooks::finalize`): the snow type when the block's biome is in
//! `#minecraft:spawns_snow_foxes`, else red (no draw); the mouth item roll from `L`
//! (one in five, then the loot odds); a fox group's third member and later are babies
//! (`shouldSpawnBaby` false: the baby chance is never drawn); `Mob`'s part.
//!
//! **Behaviour** (`Hooks::pre_ai_step`, `post_tick`, `move_control_tick`): the eat counter
//! (finishing consumable food at 600 ticks, the eating sound after 560), the state clears
//! when it has no target, the input zeroing while it sleeps, the aggro sound while
//! defending, waking up in water, with a target or in a thunderstorm, the faceplant block
//! event and the interested/crouch animation amounts. The move control does not run while
//! the fox cannot move (sleeping, sitting, faceplanted).
//!
//! **Breeding** (`Hooks::get_breed_offspring`, `on_bred`): the child takes one parent's
//! type by `E.nextBoolean()` and is trusted by both parents' love causes, the first parent's
//! first.
//!
//! The fox goals live in [`goals`] and are wired into the shared selector as
//! `GoalKind::Fox`; the mouth item is the main-hand equipment (pickup and death drop here),
//! and the avoid goals carry the fox's own predicates.

use plank_items::components::consume::{Consumable, ItemUseAnimation};
use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::records::SoundHolder;
use plank_items::registry::Holder;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::spawn::{AgeableGroup, Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::cow::item_tagged;
use crate::entity::EntityKind;
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::combat::LeapAtTargetGoal;
use crate::entity::ai::goal::movement::{AvoidEntityGoal, AvoidPredicate, RandomStrollGoal};
use crate::entity::ai::goal::target::{EntityClass, NearestAttackableTargetGoal, TargetSelector};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::entity::mob::anger::{uuid_from_ints, uuid_to_ints};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::game_event::GameEvent;
use goals::{
    ClimbOnTopOfPowderSnowGoal, DefendTrustedTargetGoal, EatBerriesGoal, FaceplantGoal,
    FoxBreedGoal, FoxFloatGoal, FoxFollowParentGoal, FoxGoal, FoxLookAtPlayerGoal,
    FoxMeleeAttackGoal, FoxPanicGoal, FoxStrollThroughVillageGoal, PerchAndSearchGoal, PounceGoal,
    SearchForItemsGoal, SeekShelterGoal, SleepGoal, StalkGoal,
};

/// The baby start age (`AgeableMob.BABY_START_AGE`).
const BABY_START_AGE: i32 = -24000;
/// `MIN_TICKS_BEFORE_EAT`.
const MIN_TICKS_BEFORE_EAT: i32 = 600;
/// `MAX_CROUCH_AMOUNT`.
const MAX_CROUCH_AMOUNT: f32 = 5.0;

/// `DATA_FLAGS_ID` bit 1: sitting.
const FLAG_SITTING: u8 = 1;
/// `DATA_FLAGS_ID` bit 4: crouching.
const FLAG_CROUCHING: u8 = 4;
/// `DATA_FLAGS_ID` bit 8: interested.
const FLAG_INTERESTED: u8 = 8;
/// `DATA_FLAGS_ID` bit 16: pouncing.
const FLAG_POUNCING: u8 = 16;
/// `DATA_FLAGS_ID` bit 32: sleeping.
const FLAG_SLEEPING: u8 = 32;
/// `DATA_FLAGS_ID` bit 64: faceplanted.
const FLAG_FACEPLANTED: u8 = 64;
/// `DATA_FLAGS_ID` bit 128: defending.
const FLAG_DEFENDING: u8 = 128;

/// `Fox.Variant`: the two fox types.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FoxType {
    /// The red fox (id 0, the default).
    #[default]
    Red,
    /// The snow fox (id 1).
    Snow,
}

impl FoxType {
    /// The synched id (`Variant.getId`).
    pub const fn id(self) -> i32 {
        match self {
            Self::Red => 0,
            Self::Snow => 1,
        }
    }

    /// The saved name (`getSerializedName`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Snow => "snow",
        }
    }

    /// `Variant.byId`: the id map with the zero out-of-range strategy.
    pub const fn by_id(id: i32) -> Self {
        match id {
            1 => Self::Snow,
            _ => Self::Red,
        }
    }

    /// `Variant.byBiome`: snow for a biome in `#minecraft:spawns_snow_foxes`, else red.
    pub fn by_biome(world: &dyn BlockWorld, pos: BlockPos) -> Self {
        let biome = crate::environment::biome_zoom::biome_at(world, pos);
        let snowy = plank_data::tags::registry_tag(
            "minecraft:worldgen/biome",
            "minecraft:spawns_snow_foxes",
        )
        .is_some_and(|tag| tag.contains(biome));
        if snowy { Self::Snow } else { Self::Red }
    }
}

/// `Fox`'s fields that are not the base mob's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoxData {
    /// `DATA_TYPE_ID`: the red or snow type.
    pub kind: FoxType,
    /// `Trusted`: the two synched entity references (`DATA_TRUSTED_ID_0/1`).
    pub trusted: [Option<u128>; 2],
    /// `DATA_FLAGS_ID`: the flag byte (see the module constants).
    pub flags: u8,
    /// `ticksSinceEaten` (not saved).
    pub ticks_since_eaten: i32,
    /// `interestedAngle` (not saved).
    pub interested_angle: f32,
    /// `interestedAngleO` (not saved).
    pub interested_angle_o: f32,
    /// `crouchAmount` (not saved).
    pub crouch_amount: f32,
    /// `crouchAmountO` (not saved).
    pub crouch_amount_o: f32,
}

impl FoxData {
    /// Whether a flag bit is set (`getFlag`).
    pub const fn flag(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// `setFlag(flag, value)`.
    pub fn set_flag(&mut self, flag: u8, value: bool) {
        if value {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    /// `isSitting`.
    pub const fn sitting(&self) -> bool {
        self.flag(FLAG_SITTING)
    }

    /// `setSitting`.
    pub fn set_sitting(&mut self, value: bool) {
        self.set_flag(FLAG_SITTING, value);
    }

    /// `isCrouching`.
    pub const fn crouching(&self) -> bool {
        self.flag(FLAG_CROUCHING)
    }

    /// `setIsCrouching`.
    pub fn set_crouching(&mut self, value: bool) {
        self.set_flag(FLAG_CROUCHING, value);
    }

    /// `isInterested`.
    pub const fn interested(&self) -> bool {
        self.flag(FLAG_INTERESTED)
    }

    /// `setIsInterested`.
    pub fn set_interested(&mut self, value: bool) {
        self.set_flag(FLAG_INTERESTED, value);
    }

    /// `isPouncing`.
    pub const fn pouncing(&self) -> bool {
        self.flag(FLAG_POUNCING)
    }

    /// `setIsPouncing`.
    pub fn set_pouncing(&mut self, value: bool) {
        self.set_flag(FLAG_POUNCING, value);
    }

    /// `isSleeping`.
    pub const fn sleeping(&self) -> bool {
        self.flag(FLAG_SLEEPING)
    }

    /// One tick of the head tilt and crouch amounts, keeping the previous values for the
    /// client's interpolation.
    fn ease_poses(&mut self) {
        self.interested_angle_o = self.interested_angle;
        let tilt_goal = if self.interested() { 1.0 } else { 0.0 };
        self.interested_angle += (tilt_goal - self.interested_angle) * 0.4;
        self.crouch_amount_o = self.crouch_amount;
        self.crouch_amount = if self.crouching() {
            (self.crouch_amount + 0.2).min(MAX_CROUCH_AMOUNT)
        } else {
            0.0
        };
    }

    /// `setSleeping`.
    pub fn set_sleeping(&mut self, value: bool) {
        self.set_flag(FLAG_SLEEPING, value);
    }

    /// `isFaceplanted`.
    pub const fn faceplanted(&self) -> bool {
        self.flag(FLAG_FACEPLANTED)
    }

    /// `setFaceplanted`.
    pub fn set_faceplanted(&mut self, value: bool) {
        self.set_flag(FLAG_FACEPLANTED, value);
    }

    /// `isDefending`.
    pub const fn defending(&self) -> bool {
        self.flag(FLAG_DEFENDING)
    }

    /// `setDefending`.
    pub fn set_defending(&mut self, value: bool) {
        self.set_flag(FLAG_DEFENDING, value);
    }

    /// `canMove`: not sleeping, sitting or faceplanted.
    pub const fn can_move(&self) -> bool {
        !self.sleeping() && !self.sitting() && !self.faceplanted()
    }

    /// `addTrustedEntity(reference)`: the first free slot, else the second is replaced.
    pub fn add_trusted(&mut self, uuid: u128) {
        if self.trusted[0].is_some() {
            self.trusted[1] = Some(uuid);
        } else {
            self.trusted[0] = Some(uuid);
        }
    }

    /// `trusts(uuid)`: whether one trusted slot is that entity.
    pub fn trusts(&self, uuid: u128) -> bool {
        self.trusted
            .iter()
            .flatten()
            .any(|trusted| *trusted == uuid)
    }

    /// `clearTrusted`.
    pub fn clear_trusted(&mut self) {
        self.trusted = [None, None];
    }

    /// `clearStates`: every pose flag but the type.
    pub fn clear_states(&mut self) {
        self.set_interested(false);
        self.set_crouching(false);
        self.set_sitting(false);
        self.set_sleeping(false);
        self.set_defending(false);
        self.set_faceplanted(false);
    }

    /// `readAdditionalSaveData`'s fox part: the trusted list (cleared first), then
    /// `Sleeping`, `Type`, `Sitting` and `Crouching`.
    pub fn load(&mut self, nbt: &Compound) {
        self.clear_trusted();
        if let Some(Tag::List(entries)) = nbt.get("Trusted") {
            for entry in entries {
                if let Some(uuid) = entity_reference(entry) {
                    self.add_trusted(uuid);
                }
            }
        }
        self.set_sleeping(nbt.boolean("Sleeping").unwrap_or(false));
        self.kind = match nbt.string("Type") {
            Some("snow") => FoxType::Snow,
            _ => FoxType::Red,
        };
        self.set_sitting(nbt.boolean("Sitting").unwrap_or(false));
        self.set_crouching(nbt.boolean("Crouching").unwrap_or(false));
    }

    /// `addAdditionalSaveData`'s fox part, in the source order: `Trusted`, `Sleeping`,
    /// `Type`, `Sitting`, `Crouching`.
    pub fn save(&self, out: &mut Compound) {
        let trusted: Vec<Tag> = self
            .trusted
            .iter()
            .flatten()
            .map(|uuid| Tag::IntArray(uuid_to_ints(*uuid).to_vec()))
            .collect();
        out.insert("Trusted", Tag::List(trusted));
        out.insert("Sleeping", self.sleeping());
        out.insert("Type", self.kind.name());
        out.insert("Sitting", self.sitting());
        out.insert("Crouching", self.crouching());
    }
}

/// The UUID of an `EntityReference` tag: a four-int array (`UUIDUtil.CODEC`).
fn entity_reference(tag: &Tag) -> Option<u128> {
    match tag {
        Tag::IntArray(parts) => match parts.as_slice() {
            [a, b, c, d] => Some(uuid_from_ints([*a, *b, *c, *d])),
            _ => None,
        },
        _ => None,
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Trusted", "Sleeping", "Type", "Sitting", "Crouching"];

/// The fox fields of `species`, if it is a fox.
pub const fn data(species: &Species) -> Option<&FoxData> {
    match species {
        Species::Fox(data) => Some(data),
        _ => None,
    }
}

/// The fox fields of `species`, mutably.
pub const fn data_mut(species: &mut Species) -> Option<&mut FoxData> {
    match species {
        Species::Fox(data) => Some(data),
        _ => None,
    }
}

/// The fox fields of the mob in `cx`.
fn fox_data(cx: &MobCtx<'_>) -> Option<FoxData> {
    data(&cx.mob().species).cloned()
}

/// The fox fields of `cx`, mutable.
fn fox_of_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut FoxData> {
    data_mut(&mut cx.mob_mut().species)
}

/// Changes the fox fields of the mob in `cx` and writes its synched values.
pub(super) fn update(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut FoxData)) {
    let type_id = cx.type_id();
    let data = match fox_of_mut(cx) {
        Some(data) => {
            f(data);
            data.clone()
        }
        None => return,
    };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}

/// Writes the fox's synched values into `synched`.
pub fn sync_data(type_id: i32, data: &FoxData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_TYPE_ID") {
        synched.set_typed(type_id, slot, DataValue::Int(data.kind.id()));
    }
    if let Some(slot) = index(type_id, "DATA_FLAGS_ID") {
        synched.set_typed(type_id, slot, DataValue::Byte(data.flags));
    }
    for (name, trusted) in [
        ("DATA_TRUSTED_ID_0", data.trusted[0]),
        ("DATA_TRUSTED_ID_1", data.trusted[1]),
    ] {
        let Some(slot) = index(type_id, name) else {
            continue;
        };
        match trusted {
            Some(uuid) => synched.set(slot, DataValue::Encoded(reference_bytes(uuid))),
            None => synched.reset(slot),
        }
    }
}

/// The wire bytes of `OPTIONAL_LIVING_ENTITY_REFERENCE`: present, then the UUID.
fn reference_bytes(uuid: u128) -> Vec<u8> {
    let mut out = Vec::with_capacity(17);
    out.push(1);
    out.extend_from_slice(&uuid.to_be_bytes());
    out
}

/// `Mth.floor` of a position: the block position of an entity.
fn block_of(pos: Vec3) -> BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating, like Java's Mth.floor"
    )]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `checkFoxSpawnRules`: the block below is in `#minecraft:foxes_spawnable_on` and the
/// position is bright enough (raw brightness above 8).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
) -> bool {
    let _ = reason;
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::blocks::families::state::in_static_tag(
        world.state(below),
        "minecraft:foxes_spawnable_on",
    ) && crate::world::light::raw_brightness(world, pos, 0) > 8
}

/// `isFood`: `#minecraft:fox_food`.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:fox_food")
}

/// The fox facts `Fox.getAmbientSound` reads before its draw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FoxAmbient {
    /// `isSleeping`.
    pub sleeping: bool,
    /// `!level.isBrightOutside()`.
    pub dark: bool,
    /// A non-spectator player in the box grown by 16.
    pub nearby_player: bool,
}

/// The facts of `Fox.getAmbientSound` for a fox at `bounds`, `None` for another mob.
pub fn ambient_facts(
    mob: &Mob,
    bounds: plank_data::shapes::Aabb,
    world: &dyn BlockWorld,
) -> Option<FoxAmbient> {
    let data = data(&mob.species)?;
    let environment = world.context_ref().environment;
    let fixed_time = matches!(
        environment.dimension,
        "minecraft:the_nether" | "minecraft:the_end"
    );
    let dark = fixed_time || environment.sky_darken >= 4;
    let mut area = bounds;
    for axis in 0..3 {
        area[axis] -= 16.0;
        area[axis + 3] += 16.0;
    }
    let nearby_player = world
        .players()
        .iter()
        .any(|player| !player.spectator && boxes_overlap(area, player.bounding_box));
    Some(FoxAmbient {
        sleeping: data.sleeping(),
        dark,
        nearby_player,
    })
}

/// Whether two boxes overlap (`AABB.intersects`).
fn boxes_overlap(a: plank_data::shapes::Aabb, b: plank_data::shapes::Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// `Fox.getAmbientSound`: the sleep sound while sleeping; at night, one `nextFloat` and a
/// tenth chance of the screech when no player is near; else the ambient sound.
pub fn ambient_sound(
    facts: FoxAmbient,
    random: &mut crate::util::java_random::JavaRandom,
) -> Option<u32> {
    use super::super::sounds::sound_id;
    if facts.sleeping {
        return sound_id("minecraft:entity.fox.sleep");
    }
    if facts.dark && random.next_float() < 0.1 && !facts.nearby_player {
        return sound_id("minecraft:entity.fox.screech");
    }
    sound_id("minecraft:entity.fox.ambient")
}

/// The fox's sound events: the plain fox ambient, hurt and death (sleep, screech and aggro
/// are separate calls).
pub fn sounds(mob: &Mob) -> super::super::sounds::MobSoundSet {
    use super::super::sounds::sound_id;
    let _ = mob;
    super::super::sounds::MobSoundSet {
        ambient: sound_id("minecraft:entity.fox.ambient"),
        hurt: sound_id("minecraft:entity.fox.hurt"),
        death: sound_id("minecraft:entity.fox.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: an animal's 1 to 3 (none for a baby).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `registerGoals`: every constructor goal of the fox in insertion order (the prey target
/// goals are added by the variant in [`set_target_goals`]).
///
/// The three avoid goals use the shared `AvoidEntityGoal` without the fox's predicates
/// (trusted players, tamed wolves, defending), and the stroll-through-village and eat
/// berries goals fail in a world without villages or berry bushes, as vanilla's do.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let float = FoxFloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Fox(FoxGoal::Float(float)));
    goals.add(
        0,
        GoalKind::Fox(FoxGoal::Climb(ClimbOnTopOfPowderSnowGoal {})),
    );
    goals.add(
        1,
        GoalKind::Fox(FoxGoal::Faceplant(FaceplantGoal::default())),
    );
    goals.add(2, GoalKind::Fox(FoxGoal::Panic(FoxPanicGoal::new(2.2))));
    goals.add(3, GoalKind::Fox(FoxGoal::Breed(FoxBreedGoal::new(1.0))));
    goals.add(
        4,
        GoalKind::AvoidEntity(
            AvoidEntityGoal::new(EntityClass::Player, 16.0, 1.6, 1.4)
                .with_predicate(AvoidPredicate::FoxPlayer),
        ),
    );
    goals.add(
        4,
        GoalKind::AvoidEntity(
            AvoidEntityGoal::new(EntityClass::Wolf, 8.0, 1.6, 1.4)
                .with_predicate(AvoidPredicate::FoxWolf),
        ),
    );
    if let Some(polar_bear) = crate::entity::types::type_id("minecraft:polar_bear") {
        goals.add(
            4,
            GoalKind::AvoidEntity(
                AvoidEntityGoal::new(EntityClass::Exact(polar_bear), 8.0, 1.6, 1.4)
                    .with_predicate(AvoidPredicate::FoxPolarBear),
            ),
        );
    }
    goals.add(5, GoalKind::Fox(FoxGoal::Stalk(StalkGoal::default())));
    goals.add(6, GoalKind::Fox(FoxGoal::Pounce(PounceGoal::default())));
    goals.add(
        6,
        GoalKind::Fox(FoxGoal::SeekShelter(SeekShelterGoal::new(1.25))),
    );
    goals.add(
        7,
        GoalKind::Fox(FoxGoal::Melee(FoxMeleeAttackGoal::new(1.2, true))),
    );
    goals.add(7, GoalKind::Fox(FoxGoal::Sleep(SleepGoal::default())));
    goals.add(
        8,
        GoalKind::Fox(FoxGoal::FollowParent(FoxFollowParentGoal::new(1.25))),
    );
    goals.add(
        9,
        GoalKind::Fox(FoxGoal::StrollThroughVillage(
            FoxStrollThroughVillageGoal::default(),
        )),
    );
    goals.add(
        10,
        GoalKind::Fox(FoxGoal::EatBerries(EatBerriesGoal::new(1.2, 12, 1))),
    );
    goals.add(10, GoalKind::LeapAtTarget(LeapAtTargetGoal::new(0.4)));
    goals.add(
        11,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    goals.add(
        11,
        GoalKind::Fox(FoxGoal::SearchForItems(SearchForItemsGoal {})),
    );
    goals.add(
        12,
        GoalKind::Fox(FoxGoal::LookAtPlayer(FoxLookAtPlayerGoal::default())),
    );
    goals.add(
        13,
        GoalKind::Fox(FoxGoal::PerchAndSearch(PerchAndSearchGoal::default())),
    );
    let _ = type_id;
    ai.targets.add(
        3,
        GoalKind::Fox(FoxGoal::DefendTrusted(DefendTrustedTargetGoal::new())),
    );
    // The variant's prey targets (land, turtle egg, fish) are added by `finalizeSpawn` and
    // on load, as vanilla does.
}

/// `setTargetGoals`: the prey targets of the variant. A red fox gets the land prey (one goal
/// for chickens or rabbits), the turtle egg and the fish at 4, 4 and 6; a snow fox gets the
/// fish at 4 and the other two at 6. Called from `finalizeSpawn` and from a load.
pub fn set_target_goals(mob: &mut Mob, kind: FoxType) {
    let Some(ai) = mob.ai.as_deref_mut() else {
        return;
    };
    // Drop the prey goals a previous call (or the constructor) added; the defend goal is a
    // `Fox` goal and stays.
    ai.targets.goals.retain(|wrapped| match &wrapped.goal {
        GoalKind::NearestAttackableTarget(goal) => !matches!(
            goal.selector,
            TargetSelector::FoxLandPrey
                | TargetSelector::FoxFish
                | TargetSelector::TurtleBabyOnLand
        ),
        _ => true,
    });
    let add = |ai: &mut MobAi, priority: i32, class: EntityClass, selector: TargetSelector| {
        ai.targets.add(
            priority,
            GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
                class, 10, false, false, selector,
            )),
        );
    };
    match kind {
        FoxType::Red => {
            add(ai, 4, EntityClass::Animal, TargetSelector::FoxLandPrey);
            add(ai, 4, EntityClass::Turtle, TargetSelector::TurtleBabyOnLand);
            add(ai, 6, EntityClass::AbstractFish, TargetSelector::FoxFish);
        }
        FoxType::Snow => {
            add(ai, 4, EntityClass::AbstractFish, TargetSelector::FoxFish);
            add(ai, 6, EntityClass::Animal, TargetSelector::FoxLandPrey);
            add(ai, 6, EntityClass::Turtle, TargetSelector::TurtleBabyOnLand);
        }
    }
}

/// `readAdditionalSaveData`'s `setTargetGoals`: the prey targets follow the loaded type.
pub fn after_load(mob: &mut Mob) {
    if let Some(data) = data(&mob.species) {
        let kind = data.kind;
        set_target_goals(mob, kind);
    }
}

/// `Fox`'s constructor draws after the goals: none, but the pathfinding maluses are set and
/// the sleep goal's countdown is drawn from `E` (vanilla draws it in the goal constructor).
pub fn constructor_draws(ai: &mut MobAi, e: &mut crate::util::java_random::JavaRandom) {
    ai.navigation.set_malus(
        crate::entity::ai::path::types::PathType::DamagingInNeighbor,
        0.0,
    );
    ai.navigation
        .set_malus(crate::entity::ai::path::types::PathType::Damaging, 0.0);
    for wrapped in &mut ai.goals.goals {
        if let GoalKind::Fox(FoxGoal::Sleep(goal)) = &mut wrapped.goal {
            goal.initialized = true;
            goal.countdown = e.next_int(crate::entity::ai::goal::reduced_tick_delay(140));
        }
    }
}

/// `getBreedOffspring`: the child's type is the first parent's when `E.nextBoolean()`,
/// else the partner's; the child is a new fox (its constructor's draws).
pub fn get_breed_offspring(
    cx: &mut MobCtx<'_>,
    partner: i32,
) -> super::super::breeding::BreedOffspring {
    use super::super::breeding::BreedOffspring;
    let Some(own) = fox_data(cx) else {
        return BreedOffspring::Generic;
    };
    let theirs = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
    {
        Some(EntityKind::Mob(mob)) => data(&mob.species).map(|data| data.kind),
        _ => None,
    };
    let Some(theirs) = theirs else {
        return BreedOffspring::Generic;
    };
    let kind = if cx.e().next_boolean() {
        own.kind
    } else {
        theirs
    };
    let type_id = cx.type_id();
    let pos = cx.base().pos;
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    if let EntityKind::Mob(mob) = &mut child.kind
        && let Species::Fox(data) = &mut mob.species
    {
        data.kind = kind;
    }
    BreedOffspring::Child(Box::new(child))
}

/// `FoxBreedGoal.breed`'s trust part: the child trusts the first parent's love cause, then
/// the partner's when it is another player.
pub fn on_bred(cx: &mut MobCtx<'_>, partner: i32, child: Option<i32>) {
    let Some(child) = child else {
        return;
    };
    let own = love_cause(cx, cx.id);
    let theirs = love_cause(cx, partner);
    for (index, cause) in [own, theirs].into_iter().enumerate() {
        let Some(cause) = cause else {
            continue;
        };
        if index == 1 && own == Some(cause) {
            continue;
        }
        let Some(entity) = cx.world.context().entities.get_mut(child) else {
            return;
        };
        if let EntityKind::Mob(mob) = &mut entity.kind
            && let Species::Fox(data) = &mut mob.species
        {
            data.add_trusted(cause);
        }
        super::super::spawn::sync_data(entity);
    }
}

/// The love cause of the stored mob `id`: the player UUID it bred for.
fn love_cause(cx: &MobCtx<'_>, id: i32) -> Option<u128> {
    match cx.world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => mob.mob.ageable.and_then(|ageable| ageable.love_cause),
        _ => None,
    }
}

/// The mouth item: the main-hand equipment.
fn mouth_item(cx: &MobCtx<'_>) -> ItemStack {
    cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).clone()
}

/// `isConsumableFood`: the stack has both the food and the consumable components.
fn is_consumable_food(stack: &ItemStack) -> bool {
    stack.get(ComponentType::FOOD).is_some() && stack.get(ComponentType::CONSUMABLE).is_some()
}

/// `Fox.canHoldItem(stack)`: the mouth is empty, or the fox has eaten and the new item is
/// consumable food while the held one is not.
pub fn can_hold_item(cx: &MobCtx<'_>, stack: &ItemStack) -> bool {
    let held = mouth_item(cx);
    if held.is_empty() {
        return true;
    }
    let ticks = fox_data(cx).map_or(0, |data| data.ticks_since_eaten);
    ticks > 0 && is_consumable_food(stack) && !is_consumable_food(&held)
}

/// `Fox.pickUpItem` of the item entity `item_entity` holding `stack`: all but one of the
/// stack is split off and dropped anew, the old mouth item is spat out, one goes to the
/// mouth with a guaranteed drop, `take` carries what is left (nothing) and the item entity is
/// discarded. Paper asks the pickup hook first, and a refusal changes nothing. Whether the
/// fox took from the stack.
pub(crate) fn pick_up_item(cx: &mut MobCtx<'_>, item_entity: i32, stack: &ItemStack) -> bool {
    use super::super::pickup;

    let count = stack.count();
    if !can_hold_item(cx, stack)
        || pickup::pickup_refused_by_hook(cx, Some(item_entity), stack, count - 1)
    {
        return false;
    }
    let mut one = stack.clone();
    one.set_count(1);
    if count > 1 {
        if let Some(EntityKind::Item(item)) = cx
            .world
            .context()
            .entities
            .get_mut(item_entity)
            .map(|entity| &mut entity.kind)
        {
            item.stack_mut().shrink(count - 1);
        }
        let extra = ItemStack::new(stack.item(), count - 1, stack.patch().clone());
        let pos = cx.base().pos;
        super::chicken::spawn_at(cx, extra, pos);
    }
    let old = mouth_item(cx);
    if !old.is_empty() {
        spit_out_item(cx, old);
    }
    pickup::thrown_item_picked_up(cx, item_entity, &one);
    pickup::replace_item_slot(cx, EquipmentSlot::Mainhand, one);
    // `setGuaranteedDrop(MAINHAND)`.
    cx.mob_mut()
        .mob
        .drop_chances
        .set(EquipmentSlot::Mainhand, 2.0);
    pickup::announce_take(cx, item_entity, stack, 0);
    crate::entity::remove_entity(
        cx.world,
        item_entity,
        crate::entity::RemovalReason::Discarded,
    );
    if let Some(data) = fox_of_mut(cx) {
        data.ticks_since_eaten = 0;
    }
    true
}

/// `Fox.spitOutItem(stack)`: an item entity in front of the fox with a 40-tick pickup
/// delay, thrown by it, and the spit sound.
fn spit_out_item(cx: &mut MobCtx<'_>, stack: ItemStack) {
    if stack.is_empty() {
        return;
    }
    let base = cx.base();
    let rad = f64::from(base.yaw) * std::f64::consts::PI / 180.0;
    let pos = Vec3::new(
        base.pos.x - rad.sin(),
        base.pos.y + 1.0,
        base.pos.z + rad.cos(),
    );
    let thrower = base.uuid;
    let context = cx.world.context();
    let item_id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = crate::util::uuid::insecure_uuid(random);
    let yaw = crate::entity::item::constructor_yaw(random);
    let motion = crate::entity::item::default_motion(random);
    let spec = crate::entity::item::SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion,
        pickup_delay: 40,
        thrower: Some(thrower),
    };
    let entity = crate::entity::item::new_entity(item_id, uuid, stack, &spec, yaw);
    crate::entity::add_fresh_entity(cx.world, entity);
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.fox.spit") {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// `canEat`: consumable food in the mouth, no target, on the ground and awake.
fn can_eat(cx: &MobCtx<'_>, stack: &ItemStack) -> bool {
    is_consumable_food(stack)
        && cx.target().is_none()
        && cx.base().on_ground
        && !data(&cx.mob().species).is_some_and(FoxData::sleeping)
}

/// `Consumable.onConsume` of the fox: the consume sounds and the event, then one item is
/// used. A food does not heal a mob; the other consumable effects (stews, chorus teleport)
/// are a known gap.
fn finish_eating(cx: &mut MobCtx<'_>, stack: &ItemStack) {
    let Some(ComponentValue::Consumable(consumable)) = stack.get(ComponentType::CONSUMABLE) else {
        return;
    };
    consume_sounds(cx, consumable, stack.get(ComponentType::FOOD).is_some());
    // `drink` or `eat`, by the animation.
    cx.game_event(if consumable.animation == ItemUseAnimation::Drink {
        GameEvent::DRINK
    } else {
        GameEvent::EAT
    });
    let mut stack = stack.clone();
    stack.shrink(1);
    cx.mob_mut()
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, stack);
}

/// The draws of the 16 item particles of a consume (four each); only a client shows them.
fn particle_draws(cx: &mut MobCtx<'_>) {
    for _ in 0..16 * 4 {
        cx.e().next_float();
    }
}

/// `emitParticlesAndSounds`, then `FoodProperties.onConsume`'s sound, all drawn from the
/// mob's random. 26.3 draws the eat volume, eat pitch and drink pitch before the particles
/// and plays the food sound through the level, a silent fox included; 26.4 draws the
/// particles first, only the chosen branch and nothing without a sound.
fn consume_sounds(cx: &mut MobCtx<'_>, consumable: &Consumable, food: bool) {
    let old = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    let drink = consumable.animation == ItemUseAnimation::Drink;
    let sound = consumable.sound.as_ref();
    if !old && consumable.has_consume_particles {
        particle_draws(cx);
    }
    let (volume, pitch) = if old {
        let volume = if cx.e().next_boolean() { 0.5 } else { 1.0 };
        let pitch = triangle(cx, 0.2);
        let drink_pitch = cx.e().next_float() * 0.1 + 0.9;
        if consumable.has_consume_particles {
            particle_draws(cx);
        }
        if drink {
            (0.5, drink_pitch)
        } else {
            (volume, pitch)
        }
    } else if sound.is_none() {
        return;
    } else if drink {
        (0.5, cx.e().next_float() * 0.1 + 0.9)
    } else {
        let volume = if cx.e().next_boolean() { 0.5 } else { 1.0 };
        (volume, triangle(cx, 0.2))
    };
    let Some(sound) = sound else {
        return;
    };
    holder_sound(cx, sound, volume, pitch, false);
    if food {
        let pitch = triangle(cx, 0.4);
        holder_sound(cx, sound, 1.0, pitch, old);
    }
}

/// `RandomSource.triangle(1, deviation)` in floats.
fn triangle(cx: &mut MobCtx<'_>, deviation: f32) -> f32 {
    1.0 + deviation * (cx.e().next_float() - cx.e().next_float())
}

/// `sound` at the mob in its sound category; a silent mob plays it only `through_level`.
fn holder_sound(
    cx: &mut MobCtx<'_>,
    sound: &SoundHolder,
    volume: f32,
    pitch: f32,
    through_level: bool,
) {
    let Some(entity) = cx.entity() else {
        return;
    };
    if entity.base.silent && !through_level {
        return;
    }
    let pos = entity.base.pos;
    let source = cx.mob().sound_source();
    let event = match sound {
        Holder::Reference(sound) => EntityEvent::Sound {
            sound: sound.id(),
            source,
            pos,
            volume,
            pitch,
            except: None,
        },
        Holder::Direct(direct) => EntityEvent::DirectSound {
            sound: crate::world::events::DirectSound {
                location: direct.sound_id.clone(),
                fixed_range: direct.range,
            },
            source,
            pos,
            volume,
            pitch,
            except: None,
        },
    };
    cx.world.context().events.entities.push(event);
}

/// `Fox.aiStep`: the eat counter, the cleared states when it has no target, the zeroed
/// inputs while it sleeps and the aggro sound while defending. Runs before the living step.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let Some(mut data) = fox_data(cx) else {
        return;
    };
    let effective_ai = !cx.mob().mob.no_ai && cx.is_alive();
    if effective_ai {
        data.ticks_since_eaten += 1;
        let mouth = mouth_item(cx);
        if can_eat(cx, &mouth) {
            if data.ticks_since_eaten > MIN_TICKS_BEFORE_EAT {
                finish_eating(cx, &mouth);
                data.ticks_since_eaten = 0;
            } else if data.ticks_since_eaten > MIN_TICKS_BEFORE_EAT - 40
                && cx.e().next_float() < 0.1
            {
                play_eating_sound(cx);
                cx.entity_event(45);
            }
        }
        if cx.target().is_none() {
            data.set_crouching(false);
            data.set_interested(false);
        }
    }
    if data.sleeping() {
        let body = &mut cx.mob_mut().mob.body;
        body.jumping = false;
        body.xxa = 0.0;
        body.zza = 0.0;
    }
    if data.defending()
        && cx.e().next_float() < 0.05
        && let Some(sound) = super::super::sounds::sound_id("minecraft:entity.fox.aggro")
    {
        cx.sound(sound, 1.0, 1.0);
    }
    update(cx, |stored| *stored = data);
}

/// `Fox.tick`'s part after the living tick: wake up in water, with a target or in a
/// thunderstorm; drop the sitting pose in water or asleep; the faceplant block event; the
/// interested and crouch amounts.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let Some(mut fox) = fox_data(cx) else {
        return;
    };
    if !cx.mob().mob.no_ai {
        react_to_surroundings(cx, &mut fox);
    }
    // Head tilt and crouch ease on with or without AI.
    fox.ease_poses();
    update(cx, |stored| *stored = fox);
}

/// The poses a thinking fox gives up, and the dirt it kicks up while stuck head first.
fn react_to_surroundings(cx: &mut MobCtx<'_>, fox: &mut FoxData) {
    let swimming = cx.base().physics.in_water;
    let storm = cx.environment().thundering;
    if swimming || storm || cx.target().is_some() {
        fox.set_sleeping(false);
    }
    // Read after the wake-up: only a fox still asleep is made to stand.
    if swimming || fox.sleeping() {
        fox.set_sitting(false);
    }
    // One level draw, spent only while faceplanted.
    if !fox.faceplanted() || cx.l().next_float() >= 0.2 {
        return;
    }
    let spot = cx.base().block_pos();
    let dug = cx.world.state(spot);
    let quiet = cx.base().silent;
    crate::world::destroy_particles_event(cx.world, quiet, spot, dug);
}

/// `FoxMoveControl.tick`: whether the default move control is skipped (a fox that cannot
/// move - sleeping, sitting or faceplanted - runs nothing).
pub fn move_control_skips(cx: &MobCtx<'_>) -> bool {
    !data(&cx.mob().species).is_some_and(FoxData::can_move)
}

/// `Fox.playEatingSound`: the fox eat sound at the mob.
fn play_eating_sound(cx: &mut MobCtx<'_>) {
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.fox.eat") {
        let volume = super::super::living::sound_volume(cx.type_id());
        let pitch = super::super::sounds::voice_pitch(cx);
        cx.sound(sound, volume, pitch);
    }
}

/// `Fox`'s hooks: FO overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn constructor_draws(&self, ai: &mut MobAi, e: &mut crate::util::java_random::JavaRandom) {
        constructor_draws(ai, e);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        _yaw: f32,
    ) {
        let block = block_of(pos);
        // `FoxGroupData`: the first fox reads the biome, its pack keeps the type.
        let kind = if let Some(kind) = group.fox {
            kind
        } else {
            let kind = FoxType::by_biome(&*fin.world, block);
            group.fox = Some(kind);
            kind
        };
        if let Some(data) = data_mut(&mut fin.mob.species) {
            data.kind = kind;
        }
        set_target_goals(fin.mob, kind);
        // `populateDefaultEquipmentSlots` on the level random.
        let item = {
            let random = fin.l();
            if random.next_float() < 0.2 {
                let odds = random.next_float();
                Some(if odds < 0.05 {
                    "minecraft:emerald"
                } else if odds < 0.2 {
                    "minecraft:egg"
                } else if odds < 0.4 {
                    // `nextBoolean()`: the top bit of the next 32-bit draw.
                    if random.next_int() < 0 {
                        "minecraft:rabbit_foot"
                    } else {
                        "minecraft:rabbit_hide"
                    }
                } else if odds < 0.6 {
                    "minecraft:wheat"
                } else if odds < 0.8 {
                    "minecraft:leather"
                } else {
                    "minecraft:feather"
                })
            } else {
                None
            }
        };
        if let Some(item) = item {
            fin.equip(EquipmentSlot::Mainhand, item);
        }
        // `FoxGroupData`: `shouldSpawnBaby` false (no baby draw) and a group member from
        // the third on is a baby.
        let size = {
            let ageable = group.ageable.get_or_insert(AgeableGroup {
                should_spawn_baby: false,
                ..AgeableGroup::default()
            });
            ageable.size
        };
        if size >= 2
            && let Some(ageable) = &mut fin.mob.mob.ageable
        {
            ageable.age = BABY_START_AGE;
        }
        fin.ageable(group);
        fin.mob_part();
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds(mob)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        experience_reward(cx)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        get_breed_offspring(cx, partner)
    }

    fn on_bred(&self, cx: &mut MobCtx<'_>, partner: i32, child: Option<i32>) {
        on_bred(cx, partner, child);
    }

    fn pre_ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        post_tick(cx);
    }

    fn move_control_tick(
        &self,
        cx: &mut MobCtx<'_>,
        _moves: &mut crate::entity::ai::control::MoveControl,
        _jump: &mut crate::entity::ai::control::JumpControl,
        _nav_done: bool,
    ) -> bool {
        // `FoxMoveControl.tick`: only a fox that can move runs the default control.
        move_control_skips(cx)
    }
}

/// `Fox.checkAndPerformAttack`'s `playSound(SoundEvents.FOX_BITE, 1.0F, 1.0F)`: at the fox,
/// unit volume and pitch, after the hurt whatever it returned.
pub fn play_bite(cx: &mut MobCtx<'_>) {
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.fox.bite") {
        cx.sound(sound, 1.0, 1.0);
    }
}

pub mod goals;

#[cfg(test)]
#[path = "fox/tests.rs"]
mod tests;
