//! `minecraft:rabbit` (M11d RB): the kind's state, codec, synched variant, biome spawn
//! variants, hop controls, rabbit goals, breeding and the killer bunny.
//!
//! **Saved keys** ([`RabbitData`], [`KEYS`]): `RabbitType` (the legacy int codec of the
//! variant: 0 brown, 1 white, 2 black, 3 white splotched, 4 gold, 5 salt, 99 evil) and
//! `MoreCarrotTicks` (the carrot raid cooldown).
//!
//! **Synched values** ([`sync_data`]): `DATA_TYPE_ID`, the variant id; the default (brown,
//! 0) stays unset.
//!
//! **Spawn** (`Hooks::finalize`): the biome variant from the level random `L` (one bounded
//! draw of 100), then the ageable part (the rabbit group data's baby chance 1.0) and
//! `Mob`'s part. The group's shared variant is not modelled: each rabbit reads the biome (a
//! known difference, as the fox's).
//!
//! **Behaviour** (`Hooks::custom_server_ai_step`, `Hooks::ai_step`,
//! `Hooks::jump_from_ground`, `Hooks::jump_control_tick`): the hop. The custom AI step runs
//! the jump delay and carrot counters, the landing delay, the killer bunny's lunge, the hop
//! start (with the jump sound's two draws) and the move control's speed pre-step; the jump
//! hook supplies the rabbit's jump power and the extra push; the jump control hook turns a
//! requested jump into `startJumping`; the AI step hook counts the jump duration.
//!
//! **The killer bunny** ([`set_variant`]): variant 99 adds the melee attack and the player
//! and wolf targets, raises the armor base to 8 and adds the transient +5 attack damage.
//! [`set_variant_named`] also names it "Killer Bunny" when it has no custom name.
//!
//! Known differences: the spawn group's shared variant (every rabbit reads the biome, as the
//! fox); a killer bunny loaded from NBT keeps no automatic name (the load has no entity
//! base); its attack sound is not played; the move control's `nextJumpSpeed` bookkeeping is
//! redone at the tick from the wanted speed instead of at every `setWantedPosition`.

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::spawn::{AgeableGroup, Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::ai::control::{JumpControl, MoveOperation};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::{BreedGoal, TemptGoal};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::{EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal};
use crate::entity::ai::{MobAi, Navigator};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::living::travel;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

pub mod goals;

use goals::{RabbitAvoidEntityGoal, RabbitGoal, RabbitPanicGoal, RaidGardenGoal};

/// `Rabbit.STROLL_SPEED_MOD`.
pub const STROLL_SPEED: f64 = 0.6;
/// `Rabbit.BREED_SPEED_MOD`.
pub const BREED_SPEED: f64 = 0.8;
/// `Rabbit.FOLLOW_SPEED_MOD` (the tempt speed).
pub const FOLLOW_SPEED: f64 = 1.0;
/// `Rabbit.FLEE_SPEED_MOD` (the panic and avoid speed).
pub const FLEE_SPEED: f64 = 2.2;
/// `Rabbit.ATTACK_SPEED_MOD`.
pub const ATTACK_SPEED: f64 = 1.4;
/// `Rabbit.BABY_JUMP_HEIGHT`.
pub const BABY_JUMP_HEIGHT: f64 = 0.5;
/// `Rabbit.ADULT_JUMP_HEIGHT`.
pub const ADULT_JUMP_HEIGHT: f64 = 1.5;
/// `Rabbit.JUMP_DELAY_TICKS`.
pub const JUMP_DELAY_TICKS: i32 = 10;
/// `Rabbit.PANIC_JUMP_DELAY_TICKS`.
pub const PANIC_JUMP_DELAY_TICKS: i32 = 3;
/// `Rabbit.JUMP_DURATION_IN_TICKS`.
pub const JUMP_DURATION_TICKS: i32 = 15;
/// `Rabbit.MORE_CARROTS_DELAY`.
pub const MORE_CARROTS_DELAY: i32 = 40;

/// `Rabbit.Variant`, in enum order (the legacy ids are sparse).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RabbitVariant {
    /// `BROWN` (0), the default.
    #[default]
    Brown,
    /// `WHITE` (1).
    White,
    /// `BLACK` (2).
    Black,
    /// `WHITE_SPLOTCHED` (3).
    WhiteSplotched,
    /// `GOLD` (4).
    Gold,
    /// `SALT` (5).
    Salt,
    /// `EVIL` (99): the killer bunny.
    Evil,
}

impl RabbitVariant {
    /// `Variant.values()`: the enum order.
    pub const ALL: [Self; 7] = [
        Self::Brown,
        Self::White,
        Self::Black,
        Self::WhiteSplotched,
        Self::Gold,
        Self::Salt,
        Self::Evil,
    ];

    /// `Variant.DEFAULT`.
    pub const DEFAULT: Self = Self::Brown;

    /// `id()`.
    pub const fn id(self) -> i32 {
        match self {
            Self::Brown => 0,
            Self::White => 1,
            Self::Black => 2,
            Self::WhiteSplotched => 3,
            Self::Gold => 4,
            Self::Salt => 5,
            Self::Evil => 99,
        }
    }

    /// `getSerializedName()`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Brown => "brown",
            Self::White => "white",
            Self::Black => "black",
            Self::WhiteSplotched => "white_splotched",
            Self::Gold => "gold",
            Self::Salt => "salt",
            Self::Evil => "evil",
        }
    }

    /// `byId`: the sparse id map with the brown default.
    pub const fn by_id(id: i32) -> Self {
        match id {
            1 => Self::White,
            2 => Self::Black,
            3 => Self::WhiteSplotched,
            4 => Self::Gold,
            5 => Self::Salt,
            99 => Self::Evil,
            _ => Self::Brown,
        }
    }

    /// The index in [`Self::ALL`] (the oracle's `values()` index).
    pub const fn index(self) -> usize {
        match self {
            Self::Brown => 0,
            Self::White => 1,
            Self::Black => 2,
            Self::WhiteSplotched => 3,
            Self::Gold => 4,
            Self::Salt => 5,
            Self::Evil => 6,
        }
    }

    /// `getRandomRabbitVariant`'s variant pick: one draw of the level random `L` always,
    /// then the biome's tags decide.
    pub fn random(l: &mut dyn RandomSource, white: bool, gold: bool) -> Self {
        let random_val = l.next_int_bounded(100);
        if white {
            if random_val < 80 {
                Self::White
            } else {
                Self::WhiteSplotched
            }
        } else if gold {
            Self::Gold
        } else if random_val < 50 {
            Self::Brown
        } else if random_val < 90 {
            Self::Salt
        } else {
            Self::Black
        }
    }
}

/// `Rabbit`'s fields: the variant and the carrot ticks (saved), and the hop state (runtime).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RabbitData {
    /// `DATA_TYPE_ID`: the variant.
    pub variant: RabbitVariant,
    /// `moreCarrotTicks`: counts down after a raid, `E.nextInt(3)` a tick.
    pub more_carrot_ticks: i32,
    /// `jumpTicks` (not saved).
    pub jump_ticks: i32,
    /// `jumpDuration` (not saved).
    pub jump_duration: i32,
    /// `wasOnGround` (not saved).
    pub was_on_ground: bool,
    /// `jumpDelayTicks` (not saved).
    pub jump_delay_ticks: i32,
    /// `RabbitJumpControl.canJump` (not saved).
    pub can_jump: bool,
    /// `RabbitMoveControl.nextJumpSpeed` (not saved).
    pub next_jump_speed: f64,
}

impl RabbitData {
    /// `readAdditionalSaveData`'s species part: `RabbitType` (legacy int codec, the default
    /// when absent) and `MoreCarrotTicks`.
    pub fn load(&mut self, nbt: &Compound) {
        self.variant = RabbitVariant::by_id(nbt.int("RabbitType").unwrap_or(0));
        self.more_carrot_ticks = nbt.int("MoreCarrotTicks").unwrap_or(0);
    }

    /// `addAdditionalSaveData`'s species part, in source order.
    pub fn save(&self, out: &mut Compound) {
        out.insert("RabbitType", Tag::Int(self.variant.id()));
        out.insert("MoreCarrotTicks", Tag::Int(self.more_carrot_ticks));
    }

    /// `wantsMoreFood`: no raid cooldown left.
    pub const fn wants_more_food(&self) -> bool {
        self.more_carrot_ticks <= 0
    }
}

/// `Rabbit`'s hooks: RB overrides the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn constructor_draws(&self, ai: &mut MobAi, e: &mut crate::util::java_random::JavaRandom) {
        // `idleAnimationTimeout = this.random.nextInt(40) + 180`: the value drives a client
        // animation only, but the draw is real.
        let _ = e.next_int(40);
        // `Rabbit`'s constructor body: `setSpeedModifier(0.0)` sets the navigation's speed
        // and a MOVE_TO wanted position at the origin (the move control's first turn).
        ai.navigation.set_speed_modifier(0.0);
        let wanted = ai.moves.wanted;
        ai.moves
            .set_wanted_position(wanted.x, wanted.y, wanted.z, 0.0);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        _yaw: f32,
    ) {
        finalize(fin, group, pos);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        _l: &mut dyn RandomSource,
    ) -> bool {
        check_spawn_rules(world, pos)
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        _brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        custom_server_ai_step(cx);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        get_breed_offspring(cx, partner)
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["RabbitType", "MoreCarrotTicks"];

/// The synched values the record decides: the variant id, the default unset.
pub fn sync_data(type_id: i32, data: &RabbitData, synched: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_TYPE_ID") else {
        return;
    };
    if data.variant == RabbitVariant::DEFAULT {
        synched.reset(slot);
    } else {
        synched.set(slot, DataValue::Int(data.variant.id()));
    }
}

/// `registerGoals` in insertion order: the shared goals plus the rabbit's own.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(
        1,
        GoalKind::Rabbit(RabbitGoal::ClimbPowderSnow(goals::ClimbPowderSnowGoal)),
    );
    goals.add(
        1,
        GoalKind::Rabbit(RabbitGoal::Panic(RabbitPanicGoal::new(FLEE_SPEED))),
    );
    goals.add(2, GoalKind::Breed(BreedGoal::new(BREED_SPEED)));
    goals.add(
        3,
        GoalKind::Tempt(TemptGoal::for_tag(
            FOLLOW_SPEED,
            "minecraft:rabbit_food",
            false,
        )),
    );
    for (class, distance) in [
        (EntityClass::Player, 8.0),
        (EntityClass::Wolf, 10.0),
        (EntityClass::Monster, 4.0),
    ] {
        goals.add(
            4,
            GoalKind::Rabbit(RabbitGoal::Avoid(RabbitAvoidEntityGoal::new(
                class, distance, FLEE_SPEED, FLEE_SPEED,
            ))),
        );
    }
    goals.add(
        5,
        GoalKind::Rabbit(RabbitGoal::RaidGarden(RaidGardenGoal::new())),
    );
    goals.add(
        6,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(STROLL_SPEED)),
    );
    goals.add(
        11,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 10.0)),
    );
}

/// `setVariant` without the entity base: the attribute and goal side effects of the killer
/// bunny (its custom name needs the base: [`set_variant_named`]).
pub fn set_variant(mob: &mut Mob, variant: RabbitVariant) {
    if variant == RabbitVariant::Evil {
        mob.living.attributes.set_base("minecraft:armor", 8.0);
        if let Some(ai) = mob.ai.as_deref_mut() {
            register_evil_goals(ai);
        }
        mob.living.attributes.add_modifier(
            "minecraft:attack_damage",
            AttributeModifier::new("evil", 5.0, Operation::AddValue),
            false,
        );
    } else {
        // `setVariant` reads the attack damage instance in both branches: even a normal
        // rabbit saves it.
        mob.living.attributes.touch("minecraft:attack_damage");
        mob.living
            .attributes
            .remove_modifier("minecraft:attack_damage", "evil");
    }
    if let Species::Rabbit(data) = &mut mob.species {
        data.variant = variant;
    }
}

/// [`set_variant`] with the entity base at hand: also names a killer bunny that has no
/// custom name, as vanilla does with the translatable `entity.minecraft.killer_bunny`.
pub fn set_variant_named(
    base: &mut crate::entity::EntityBase,
    mob: &mut Mob,
    variant: RabbitVariant,
) {
    set_variant(mob, variant);
    if variant == RabbitVariant::Evil && base.custom_name.is_none() {
        let mut name = Compound::new();
        name.insert(
            "translate",
            Tag::String("entity.minecraft.killer_bunny".to_owned()),
        );
        base.custom_name = Some(Tag::Compound(name));
        base.custom_name_visible = true;
    }
}

/// `readAdditionalSaveData`'s `setVariant` side effects: the attribute and goal state of the
/// loaded variant. A killer bunny's custom name needs the entity base, which the mob record
/// alone does not hold (a summoned one keeps no automatic name: a known difference).
pub fn after_load(mob: &mut Mob) {
    let variant = match &mob.species {
        Species::Rabbit(data) => data.variant,
        _ => return,
    };
    set_variant(mob, variant);
}

/// `setVariant(EVIL)`'s goals: the melee attack, then the hurt-by and nearest targets.
fn register_evil_goals(ai: &mut MobAi) {
    ai.goals.add(
        4,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, ATTACK_SPEED, true)),
    );
    ai.targets.add(
        1,
        GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new()).alert_others(Vec::new())),
    );
    ai.targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Player,
            true,
        )),
    );
    ai.targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Wolf,
            true,
        )),
    );
}

/// `finalizeSpawn`: the biome variant (always one draw), then the ageable and `Mob` parts.
pub(crate) fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData, pos: Vec3) {
    let block = block_pos(pos);
    // `getRandomRabbitVariant(level, this.blockPosition())`: one draw of `L`.
    let variant = random_variant(fin, block);
    // `setVariant(variant)`: the evil side effects (never from a biome pick) and the data.
    set_variant(&mut *fin.mob, variant);
    // `RabbitGroupData` is an `AgeableMobGroupData(1.0F)`.
    group
        .ageable
        .get_or_insert(AgeableGroup::default())
        .baby_chance = 1.0;
    fin.ageable(group);
    fin.mob_part();
}

/// `getRandomRabbitVariant`: one draw of `L`, the biome tags deciding.
fn random_variant(fin: &mut Finalize<'_, '_>, block: BlockPos) -> RabbitVariant {
    let (white, gold) = rabbit_biome(fin.world, block);
    RabbitVariant::random(fin.l(), white, gold)
}

/// Whether the biome at `block` is in the white and gold rabbit tags.
fn rabbit_biome(world: &dyn BlockWorld, block: BlockPos) -> (bool, bool) {
    let biome = crate::environment::biome_zoom::biome_at(world, block);
    let in_tag = |tag: &str| {
        plank_data::tags::registry_tag("minecraft:worldgen/biome", tag)
            .is_some_and(|t| t.contains(biome))
    };
    (
        in_tag("minecraft:spawns_white_rabbits"),
        in_tag("minecraft:spawns_gold_rabbits"),
    )
}

/// `checkRabbitSpawnRules`: the block below is in `#minecraft:rabbits_spawnable_on` and the
/// position is bright enough (raw brightness above 8).
pub fn check_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::blocks::families::state::in_tag(world.state(below), "minecraft:rabbits_spawnable_on")
        && crate::world::light::raw_brightness(world, pos, 0) > 8
}

/// `PathfinderMob.checkSpawnRules` for the rabbit: `getWalkTargetValue(pos) >= 0`. `Animal`
/// values a grass block floor at 10, else the light cost itself.
pub fn check_mob_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    if plank_data::blocks::block_of_state(world.state(below))
        .is_some_and(|block| block.name == "minecraft:grass_block")
    {
        return true;
    }
    crate::entity::ai::random_pos::light_cost(world, pos) >= 0.0
}

/// `isFood`: `#minecraft:rabbit_food`.
pub fn is_food(item: ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:rabbit_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `getBreedOffspring`: the biome variant first, then the 1-in-20 mutation and the parent
/// pick; the child is created (its constructor draws from `E`) and given the variant.
pub fn get_breed_offspring(
    cx: &mut MobCtx<'_>,
    partner: i32,
) -> super::super::breeding::BreedOffspring {
    use super::super::breeding::BreedOffspring;

    let own = match &cx.mob().species {
        Species::Rabbit(data) => data.variant,
        _ => return BreedOffspring::Generic,
    };
    let theirs = cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
        .and_then(|kind| match kind {
            crate::entity::EntityKind::Mob(mob) => match &mob.species {
                Species::Rabbit(data) => Some(data.variant),
                _ => None,
            },
            _ => None,
        });
    let pos = cx.base().pos;
    let block = block_pos(pos);
    let (white, gold) = rabbit_biome(cx.world.as_dyn(), block);
    let mut variant = RabbitVariant::random(cx.l(), white, gold);
    if cx.e().next_int(20) != 0 {
        variant = match theirs {
            Some(theirs) if cx.e().next_boolean() => theirs,
            _ => own,
        };
    }
    let type_id = cx.type_id();
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    if let crate::entity::EntityKind::Mob(child_mob) = &mut child.kind {
        set_variant_named(&mut child.base, child_mob, variant);
        if let Species::Rabbit(child_data) = &child_mob.species {
            sync_data(type_id, child_data, &mut child.base.data);
        }
    }
    BreedOffspring::Child(Box::new(child))
}

// =============================================================================================
// The hop
// =============================================================================================

/// `customServerAiStep`: the jump delay and carrot counters, the landing delay, the killer
/// bunny's lunge, the hop start, `wasOnGround` and the move control's speed pre-step (the
/// default move control ticks after this, as vanilla's does).
pub fn custom_server_ai_step(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    if rabbit_data(cx.mob).is_none() {
        return;
    }
    count_down_hop_clocks(cx);
    if cx.mob.base().on_ground {
        apply_landing_delay(cx);
        killer_bunny_lunge(cx);
        start_wanted_hop(cx);
    }
    let grounded_now = cx.mob.base().on_ground;
    set_rabbit_fields(cx.mob, |data| data.was_on_ground = grounded_now);
    move_control_pre_step(cx);
}

/// Counts the hop delay and the carrot ticks down; the carrot clock draws its next
/// step only while ticks remain, clamped at zero.
fn count_down_hop_clocks(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    if rabbit_data(cx.mob).is_some_and(|data| data.jump_delay_ticks > 0) {
        set_rabbit_fields(cx.mob, |data| data.jump_delay_ticks -= 1);
    }
    if rabbit_data(cx.mob).is_some_and(|data| data.more_carrot_ticks > 0) {
        let carrot_draw = cx.mob.e().next_int(3);
        set_rabbit_fields(cx.mob, |data| {
            data.more_carrot_ticks -= carrot_draw;
            if data.more_carrot_ticks < 0 {
                data.more_carrot_ticks = 0;
            }
        });
    }
}

/// On a fresh touchdown the jump is switched off and the next hop waits, longer at
/// a calm move speed than at a panicked one.
fn apply_landing_delay(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    if rabbit_data(cx.mob).is_some_and(|data| data.was_on_ground) {
        return;
    }
    cx.mob.mob_mut().mob.body.jumping = false;
    let control_speed = cx.moves.speed_modifier;
    set_rabbit_fields(cx.mob, |data| {
        data.jump_delay_ticks = if control_speed < 2.2 {
            JUMP_DELAY_TICKS
        } else {
            PANIC_JUMP_DELAY_TICKS
        };
        data.can_jump = false;
    });
}

/// The killer bunny lunges at a target within four blocks: face it, want its
/// position at the current speed, then jump.
fn killer_bunny_lunge(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    let rabbit = rabbit_data(cx.mob).unwrap_or_default();
    if rabbit.variant != RabbitVariant::Evil || rabbit.jump_delay_ticks != 0 {
        return;
    }
    let Some(facts) = cx.mob.target().and_then(|target| cx.mob.living(target)) else {
        return;
    };
    let rabbit_pos = cx.mob.base().pos;
    if dist_sqr(rabbit_pos, facts.pos) >= 16.0 {
        return;
    }
    face_point(
        &mut cx.mob.base_mut().yaw,
        facts.pos.x,
        facts.pos.z,
        rabbit_pos,
    );
    let lunge_speed = cx.moves.speed_modifier;
    cx.moves
        .set_wanted_position(facts.pos.x, facts.pos.y, facts.pos.z, lunge_speed);
    start_jumping(cx.mob);
    set_rabbit_fields(cx.mob, |data| data.was_on_ground = true);
}

/// A wanted move starts a hop toward the path's next point (or the wanted position
/// when there is no path); a jump-control request instead arms the next jump.
fn start_wanted_hop(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    if cx.jump.jump {
        if !rabbit_data(cx.mob).is_some_and(|data| data.can_jump) {
            set_rabbit_fields(cx.mob, |data| data.can_jump = true);
        }
        return;
    }
    let hop_delay = rabbit_data(cx.mob).map_or(0, |data| data.jump_delay_ticks);
    if !(cx.moves.has_wanted() && hop_delay == 0) {
        return;
    }
    let body_width = cx.mob.base().width;
    let hop_towards = cx
        .nav
        .path()
        .filter(|path| !path.is_done())
        .map_or(cx.moves.wanted, |path| {
            path.entity_pos_at(path.next, body_width)
        });
    let rabbit_pos = cx.mob.base().pos;
    face_point(
        &mut cx.mob.base_mut().yaw,
        hop_towards.x,
        hop_towards.z,
        rabbit_pos,
    );
    start_jumping(cx.mob);
}

/// `RabbitMoveControl.tick`'s pre-step: zero the speed on the ground without a jump, else
/// use the next jump speed; `setSpeedModifier` also sets the navigation's speed.
fn move_control_pre_step(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    let on_ground = cx.mob.base().on_ground;
    let jumping = cx.mob.mob().mob.body.jumping;
    let want_jump = cx.jump.jump;
    if on_ground && !jumping && !want_jump {
        set_speed_modifier(cx, 0.0);
    } else if cx.moves.has_wanted() || cx.moves.operation == MoveOperation::Jumping {
        // A wanted position the navigation set did not pass through the rabbit's move
        // control: its recorded jump speed is redone here (water 1.5).
        let wanted_speed = cx.moves.speed_modifier;
        let speed = if wanted_speed > 0.0 {
            if cx.mob.base().physics.in_water {
                1.5
            } else {
                wanted_speed
            }
        } else {
            rabbit_data(cx.mob).map_or(0.0, |data| data.next_jump_speed)
        };
        set_speed_modifier(cx, speed);
    }
}

/// `Rabbit.setSpeedModifier`: the navigation's speed and the move control's wanted position.
pub(super) fn set_speed_modifier(cx: &mut crate::entity::ai::AiCx<'_, '_>, requested_speed: f64) {
    cx.nav.set_speed_modifier(requested_speed);
    let destination = cx.moves.wanted;
    // `RabbitMoveControl.setWantedPosition`: in water the hop speed is fixed at
    // 1.5 whatever was requested, and a positive speed becomes the next jump speed.
    let effective_speed = match (cx.mob.base().physics.in_water, requested_speed) {
        (true, _) => 1.5,
        (false, speed) => speed,
    };
    cx.moves
        .set_wanted_position(destination.x, destination.y, destination.z, effective_speed);
    match effective_speed {
        speed if speed > 0.0 => {
            set_rabbit_fields(cx.mob, |data| data.next_jump_speed = speed);
        }
        _ => {}
    }
}

/// `startJumping`: jumping on, the duration and ticks reset, and `setJumping(true)`'s jump
/// sound with its two draws of `E`.
pub fn start_jumping(cx: &mut MobCtx<'_>) {
    cx.mob_mut().mob.body.jumping = true;
    set_rabbit_fields(cx, |data| {
        data.jump_duration = JUMP_DURATION_TICKS;
        data.jump_ticks = 0;
    });
    let a = cx.e().next_float();
    let b = cx.e().next_float();
    let pitch = ((a - b) * 0.2 + 1.0) * 0.8;
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.rabbit.jump") {
        cx.sound(sound, 1.0, pitch);
    }
}

/// `RabbitJumpControl.tick`: a wanted jump starts one and is cleared.
pub fn jump_control_tick(cx: &mut MobCtx<'_>, jump: &mut JumpControl) {
    if jump.jump {
        start_jumping(cx);
        jump.jump = false;
    }
}

/// `Rabbit.aiStep`'s tail: count the jump ticks, clear the jump after its duration.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let Some(data) = rabbit_data(cx) else {
        return;
    };
    if data.jump_ticks != data.jump_duration {
        set_rabbit_fields(cx, |data| data.jump_ticks += 1);
    } else if data.jump_duration != 0 {
        set_rabbit_fields(cx, |data| {
            data.jump_ticks = 0;
            data.jump_duration = 0;
        });
        cx.mob_mut().mob.body.jumping = false;
    }
}

/// `Rabbit.getJumpPower`: the hop's base power (0.2 under a slow speed, 0.5 against a step
/// or a wall, 0.3 otherwise), then the living jump power with that base over 0.42.
pub fn jump_power(
    base_power: f32,
    jump_strength: f64,
    block_factor: f32,
    jump_boost: Option<i32>,
) -> f32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let strength = jump_strength as f32;
    #[allow(clippy::cast_precision_loss, reason = "small amplifiers")]
    let boost = jump_boost.map_or(0.0, |amplifier| 0.1 * (amplifier as f32 + 1.0));
    strength * (base_power / 0.42) * block_factor + boost
}

/// The hop's base power: 0.2 when the next jump speed is at most 0.6, 0.5 when the path's
/// next position is above the mob or it is against a wall or a step, 0.3 otherwise.
pub fn base_jump_power(
    next_jump_speed: f64,
    y: f64,
    width: f32,
    horizontal_collision: bool,
    jumping: bool,
    ai: Option<&MobAi>,
) -> f32 {
    let mut base = 0.3_f32;
    if next_jump_speed <= 0.6 {
        base = 0.2;
    }
    if let Some(ai) = ai
        && let Some(path) = ai.navigation.path()
        && !path.is_done()
        && path.entity_pos_at(path.next, width).y > y + 0.5
    {
        base = 0.5;
    }
    if horizontal_collision || (jumping && ai.is_some_and(|ai| ai.moves.wanted.y > y + 0.5)) {
        base = 0.5;
    }
    base
}

/// What [`jump_from_ground`] reads of the rabbit before it writes the motion.
#[allow(
    clippy::struct_excessive_bools,
    reason = "a snapshot of independent entity facts"
)]
struct JumpSnapshot {
    pos: Vec3,
    yaw: f32,
    motion: Vec3,
    baby: bool,
    jump_strength: f64,
    jump_boost: Option<i32>,
    sprinting: bool,
    width: f32,
    bounding_box: plank_data::shapes::Aabb,
    next_jump_speed: f64,
    horizontal_collision: bool,
    jumping: bool,
}

/// The snapshot of the rabbit `id`, `None` for another mob.
fn jump_snapshot(world: &dyn BlockWorld, id: i32) -> Option<JumpSnapshot> {
    let entity = world.context_ref().entities.get(id)?;
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let Species::Rabbit(data) = &mob.species else {
        return None;
    };
    let flags = crate::entity::data::index(entity.base.type_id, "DATA_SHARED_FLAGS_ID")
        .and_then(|index| entity.base.data.get(index));
    let sprinting = matches!(flags, Some(DataValue::Byte(flags)) if flags & 8 != 0);
    Some(JumpSnapshot {
        pos: entity.base.pos,
        yaw: entity.base.yaw,
        motion: entity.base.motion,
        baby: mob.is_baby(),
        jump_strength: mob.living.attributes.value("minecraft:jump_strength"),
        jump_boost: crate::entity::mob::tick::effect_amplifier(&mob.living, "minecraft:jump_boost"),
        sprinting,
        width: entity.base.width,
        bounding_box: entity.base.bounding_box(),
        next_jump_speed: data.next_jump_speed,
        horizontal_collision: entity.base.horizontal_collision,
        jumping: mob.mob.body.jumping,
    })
}

/// `Rabbit.jumpFromGround`: the living jump with the rabbit power, the extra forward push
/// of a slow jump and the jump entity event.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the AI option is forwarded through the jump chain by value"
)]
pub fn jump_from_ground(world: &mut dyn BlockWorld, id: i32, ai: Option<&mut MobAi>) -> bool {
    let Some(pre_jump) = jump_snapshot(world.as_dyn(), id) else {
        return false;
    };
    let surface_factor =
        travel::block_jump_factor(world.as_dyn(), pre_jump.pos, &pre_jump.bounding_box);
    let base_power = base_jump_power(
        pre_jump.next_jump_speed,
        pre_jump.pos.y,
        pre_jump.width,
        pre_jump.horizontal_collision,
        pre_jump.jumping,
        ai.as_deref(),
    );
    let hop_power = jump_power(
        base_power,
        pre_jump.jump_strength,
        surface_factor,
        pre_jump.jump_boost,
    );
    let mut launched =
        travel::jump_from_ground(pre_jump.motion, hop_power, pre_jump.yaw, pre_jump.sprinting);
    // A slow hop that launched without sideways motion gets a forward push on top,
    // half as tall for a baby as for an adult.
    let sideways_sqr = launched.x * launched.x + launched.z * launched.z;
    launched = match (pre_jump.next_jump_speed > 0.0, sideways_sqr < 0.01) {
        (true, true) => {
            let push_height = if pre_jump.baby {
                BABY_JUMP_HEIGHT
            } else {
                ADULT_JUMP_HEIGHT
            };
            travel::move_relative(
                launched,
                0.1,
                Vec3::new(0.0, push_height, 1.0),
                pre_jump.yaw,
            )
        }
        _ => launched,
    };
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.motion = launched;
        entity.base.needs_sync = true;
    }
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent { id, event: 1 });
    true
}

/// `Mth.floor` of a position: the block position of an entity.
fn block_pos(pos: Vec3) -> BlockPos {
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

/// The squared distance between two positions.
fn dist_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

/// `Rabbit.facePoint`: the yaw towards the point (`atan2` in degrees minus 90).
fn face_point(yaw: &mut f32, face_x: f64, face_z: f64, from: Vec3) {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
    let degrees = (crate::util::mth::atan2(face_z - from.z, face_x - from.x) * 180.0
        / f64::from(std::f32::consts::PI)) as f32;
    *yaw = degrees - 90.0;
}

/// The rabbit fields of the mob in `cx`.
fn rabbit_data(cx: &MobCtx<'_>) -> Option<RabbitData> {
    match &cx.mob().species {
        Species::Rabbit(data) => Some(data.clone()),
        _ => None,
    }
}

/// Changes the rabbit fields of the mob in `cx`.
fn set_rabbit_fields(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut RabbitData)) {
    if let Species::Rabbit(data) = &mut cx.mob_mut().species {
        f(data);
    }
}

#[cfg(test)]
mod tests;
