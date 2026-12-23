//! Evaluation of enchantment requirements ([`EffectCondition`]) against the enchantment
//! contexts (`Enchantment.damageContext`, `itemContext`, `locationContext`,
//! `entityContext`).
//!
//! Entities are seen through [`EntityFacts`]: the parts of an entity the predicates read. The
//! entry points that receive only an [`EntityRef`] build facts with [`EntityFacts::of_ref`],
//! which knows a player's type and nothing else; an entity predicate that reads something the
//! facts do not hold sees the defaults (on the ground false, no vehicle, no movement).

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, GameMode, Vec3};

use super::value::EffectRandom;
use crate::entity::EntityRef;
use crate::living::damage::DamageSource;
use crate::loot::eval::{block_matches, item_matches};
use crate::loot::table::{
    DamageSourcePredicate, EffectCondition, EffectNumber, EntityPredicate, EntityTarget,
    FlagsPredicate, FloatProvider, LocationPredicate, MovementPredicate, PlayerPredicate,
};
use crate::world::BlockWorld;

/// The player-only facts of `type_specific/player`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerFactsPart {
    /// The game mode.
    pub game_mode: GameMode,
    /// The food level.
    pub food_level: i32,
    /// The saturation.
    pub saturation: f32,
    /// The experience level.
    pub experience_level: i32,
    /// The keys of the last player-input packet.
    pub input: crate::entity::riding::RideInput,
}

/// What entity predicates read of an entity.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct EntityFacts {
    /// The entity.
    pub entity: EntityRef,
    /// Its `minecraft:entity_type` registry id, when known.
    pub type_id: Option<u32>,
    /// `position()`.
    pub pos: Vec3,
    /// `onGround()`.
    pub on_ground: bool,
    /// `isOnFire()`.
    pub on_fire: bool,
    /// `isCrouching()`.
    pub crouching: bool,
    /// `isSprinting()`.
    pub sprinting: bool,
    /// `isSwimming()`.
    pub swimming: bool,
    /// A player's `abilities.flying`.
    pub abilities_flying: bool,
    /// `isFallFlying()`.
    pub fall_flying: bool,
    /// `isInWater()`.
    pub in_water: bool,
    /// `isBaby()`.
    pub baby: bool,
    /// `isSilent()`.
    pub silent: bool,
    /// `instanceof Mob` (a stored mob; false for a player or another living entity such as an
    /// armor stand).
    pub mob: bool,
    /// `getKnownMovement()`.
    pub known_movement: Vec3,
    /// `getBbWidth()`.
    pub bb_width: f32,
    /// `getBbHeight()`.
    pub bb_height: f32,
    /// `fallDistance`.
    pub fall_distance: f64,
    /// `tickCount`.
    pub tick_count: i32,
    /// The vehicle, when riding.
    pub vehicle: Option<Box<EntityFacts>>,
    /// `getOnPos()`: the block it stands on.
    pub on_pos: BlockPos,
    /// `getBlockPosBelowThatAffectsMyMovement()`.
    pub movement_block: BlockPos,
    /// The equipment, by slot (empty slots may be left out).
    pub equipment: Vec<(EquipmentSlot, ItemStack)>,
    /// Player facts, for a player.
    pub player: Option<PlayerFactsPart>,
    /// A sheep's wool: its dye id and whether it is sheared (M11b WPS).
    pub sheep: Option<(u8, bool)>,
    /// A cube mob's size (M11c1 CU).
    pub cube_size: Option<i32>,
    /// A fishing hook's open-water flag (`FishingHook.isOpenWaterFishing`; `None` for any
    /// other entity).
    pub fishing_open_water: Option<bool>,
    /// A raider's `(hasRaid, isCaptain)`; `None` for any other entity.
    pub raider: Option<(bool, bool)>,
    /// A frog's `minecraft:frog/variant` registry key (M11d FR).
    pub frog_variant: Option<&'static str>,
    /// A chicken's `minecraft:chicken/variant` registry key (the egg it lays).
    pub chicken_variant: Option<&'static str>,
    /// A mooshroom's `minecraft:mooshroom/variant` (the mushrooms it is sheared for).
    pub mooshroom_variant: Option<&'static str>,
}

impl EntityFacts {
    /// Facts about an entity known only by reference: a player's type, nothing else.
    pub fn of_ref(entity: EntityRef) -> Self {
        Self {
            entity,
            type_id: entity.is_player().then(player_type).flatten(),
            pos: Vec3::new(0.0, 0.0, 0.0),
            on_ground: false,
            on_fire: false,
            crouching: false,
            sprinting: false,
            swimming: false,
            abilities_flying: false,
            fall_flying: false,
            in_water: false,
            baby: false,
            silent: false,
            mob: false,
            known_movement: Vec3::new(0.0, 0.0, 0.0),
            bb_width: 0.0,
            bb_height: 0.0,
            fall_distance: 0.0,
            tick_count: 0,
            vehicle: None,
            on_pos: BlockPos::new(0, 0, 0),
            movement_block: BlockPos::new(0, 0, 0),
            equipment: Vec::new(),
            player: None,
            sheep: None,
            cube_size: None,
            fishing_open_water: None,
            raider: None,
            frog_variant: None,
            chicken_variant: None,
            mooshroom_variant: None,
        }
    }

    /// Facts at `pos` with the default `getOnPos` (`0.2` below the feet) and the block below
    /// that affects movement (`0.500001` below), as when no supporting block is known.
    pub fn at(entity: EntityRef, pos: Vec3) -> Self {
        let mut facts = Self::of_ref(entity);
        facts.pos = pos;
        facts.on_pos = block_containing(Vec3::new(pos.x, pos.y - 0.2, pos.z));
        facts.movement_block = block_containing(Vec3::new(pos.x, pos.y - 0.500_001, pos.z));
        facts
    }

    fn flying(&self) -> bool {
        self.fall_flying || (self.player.is_some() && self.abilities_flying)
    }

    fn stack(&self, slot: EquipmentSlot) -> Option<&ItemStack> {
        self.equipment
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, stack)| stack)
    }
}

/// The `minecraft:player` entity type id.
pub fn player_type() -> Option<u32> {
    plank_items::registry::id_of("minecraft:entity_type", "minecraft:player")
}

/// The parameters of one enchantment context.
pub struct EffectContext<'a> {
    /// `ENCHANTMENT_LEVEL`.
    pub level: i32,
    /// `THIS_ENTITY`.
    pub this: Option<&'a EntityFacts>,
    /// `ATTACKING_ENTITY` (the damage source's causing entity).
    pub attacker: Option<&'a EntityFacts>,
    /// `DIRECT_ATTACKING_ENTITY`.
    pub direct_attacker: Option<&'a EntityFacts>,
    /// `DAMAGE_SOURCE`.
    pub source: Option<&'a DamageSource>,
    /// `TOOL` (the item context).
    pub tool: Option<&'a ItemStack>,
    /// `ORIGIN`.
    pub origin: Option<Vec3>,
    /// `ENCHANTMENT_ACTIVE` (the location context).
    pub active: Option<bool>,
    /// The level, for location and weather checks.
    pub world: Option<&'a dyn BlockWorld>,
}

impl<'a> EffectContext<'a> {
    /// A context with only an enchantment level.
    pub fn new(level: i32) -> Self {
        Self {
            level,
            this: None,
            attacker: None,
            direct_attacker: None,
            source: None,
            tool: None,
            origin: None,
            active: None,
            world: None,
        }
    }

    /// `itemContext(level, tool)`.
    pub fn item(level: i32, tool: &'a ItemStack) -> Self {
        Self {
            tool: Some(tool),
            ..Self::new(level)
        }
    }

    /// `damageContext(level, victim, source)`: this = the victim, origin = its position.
    pub fn damage(
        level: i32,
        victim: Option<&'a EntityFacts>,
        source: &'a DamageSource,
        attacker: Option<&'a EntityFacts>,
        direct_attacker: Option<&'a EntityFacts>,
    ) -> Self {
        Self {
            this: victim,
            attacker,
            direct_attacker,
            source: Some(source),
            origin: victim.map(|v| v.pos),
            ..Self::new(level)
        }
    }
}

/// Whether optional requirements hold (absent requirements always do).
pub fn requirements_met(
    requirements: Option<&EffectCondition>,
    ctx: &EffectContext<'_>,
    random: &mut dyn EffectRandom,
) -> bool {
    requirements.is_none_or(|condition| test(condition, ctx, random))
}

/// `LootItemCondition.test(context)`.
pub fn test(
    condition: &EffectCondition,
    ctx: &EffectContext<'_>,
    random: &mut dyn EffectRandom,
) -> bool {
    match condition {
        EffectCondition::AnyOf(terms) => terms.iter().any(|t| test(t, ctx, random)),
        EffectCondition::AllOf(terms) => terms.iter().all(|t| test(t, ctx, random)),
        EffectCondition::Inverted(term) => !test(term, ctx, random),
        EffectCondition::RandomChance(chance) => {
            let chance = number(chance, ctx, random);
            random.next_float() < chance
        }
        EffectCondition::MatchTool(matcher) => {
            ctx.tool.is_some_and(|tool| item_matches(matcher, tool))
        }
        EffectCondition::EntityProperties { entity, predicate } => {
            let entity = match entity {
                EntityTarget::This => ctx.this,
                EntityTarget::Attacker => ctx.attacker,
                EntityTarget::DirectAttacker => ctx.direct_attacker,
                EntityTarget::AttackingPlayer => ctx.attacker.filter(|a| a.entity.is_player()),
            };
            entity.is_some_and(|e| entity_matches(predicate, e, ctx.world))
        }
        EffectCondition::DamageSource(predicate) => ctx
            .source
            .is_some_and(|source| damage_source_matches(predicate, source, ctx)),
        EffectCondition::EnchantmentActive(active) => ctx.active == Some(*active),
        EffectCondition::LocationCheck { offset, predicate } => {
            let (Some(origin), Some(world)) = (ctx.origin, ctx.world) else {
                return false;
            };
            let at = Vec3::new(
                origin.x + f64::from(offset[0]),
                origin.y + f64::from(offset[1]),
                origin.z + f64::from(offset[2]),
            );
            location_matches(predicate, world, at)
        }
        EffectCondition::WeatherCheck {
            raining,
            thundering,
        } => ctx.world.is_some_and(|world| {
            let environment = &world.context_ref().environment;
            raining.is_none_or(|r| r == environment.raining)
                && thundering.is_none_or(|t| t == environment.thundering)
        }),
    }
}

fn number(number: &EffectNumber, ctx: &EffectContext<'_>, random: &mut dyn EffectRandom) -> f32 {
    match number {
        EffectNumber::EnchantmentLevel(value) => value.calculate(ctx.level),
        EffectNumber::Loot(provider) => float_provider(provider, random),
    }
}

fn float_provider(provider: &FloatProvider, random: &mut dyn EffectRandom) -> f32 {
    match provider {
        FloatProvider::Constant(value) => *value,
        FloatProvider::Uniform(min, max) => {
            let min = float_provider(min, random);
            let max = float_provider(max, random);
            if min >= max {
                min
            } else {
                random.next_float() * (max - min) + min
            }
        }
    }
}

/// `DamageSourcePredicate.matches` with the entities handed in (the loot context of an entity
/// table, M11a): `attacker` is the source's causing entity, `direct` its direct one.
pub fn damage_source_matches_with(
    predicate: &DamageSourcePredicate,
    source: &DamageSource,
    attacker: Option<&EntityFacts>,
    direct: Option<&EntityFacts>,
    world: Option<&dyn BlockWorld>,
) -> bool {
    let ctx = EffectContext {
        world,
        ..EffectContext::damage(0, None, source, attacker, direct)
    };
    damage_source_matches(predicate, source, &ctx)
}

/// `DamageSourcePredicate.matches`.
fn damage_source_matches(
    predicate: &DamageSourcePredicate,
    source: &DamageSource,
    ctx: &EffectContext<'_>,
) -> bool {
    let kind = plank_items::registry::id_of("minecraft:damage_type", &source.kind);
    for tag in &predicate.tags {
        let inside = kind.is_some_and(|id| tag.tag.contains(id));
        if inside != tag.expected {
            return false;
        }
    }
    if let Some(direct) = &predicate.direct_entity
        && !ctx
            .direct_attacker
            .is_some_and(|e| entity_matches(direct, e, ctx.world))
    {
        return false;
    }
    if let Some(causing) = &predicate.source_entity
        && !ctx
            .attacker
            .is_some_and(|e| entity_matches(causing, e, ctx.world))
    {
        return false;
    }
    predicate
        .is_direct
        .is_none_or(|expected| expected == (source.causing == source.direct))
}

/// `EntityPredicate.matches`: every present sub-predicate holds.
#[allow(
    clippy::too_many_lines,
    reason = "vanilla's EntityPredicate.matches, one sub-predicate after the other"
)]
pub fn entity_matches(
    predicate: &EntityPredicate,
    entity: &EntityFacts,
    world: Option<&dyn BlockWorld>,
) -> bool {
    if predicate.unsupported {
        return false;
    }
    if let Some(types) = &predicate.entity_type
        && !entity.type_id.is_some_and(|id| types.contains(id))
    {
        return false;
    }
    if let Some(flags) = &predicate.flags
        && !flags_match(flags, entity)
    {
        return false;
    }
    if let Some(movement) = &predicate.movement
        && !movement_matches(movement, entity)
    {
        return false;
    }
    let at_block = |pos: BlockPos| {
        Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        )
    };
    let located = |location: &LocationPredicate, at: Vec3| {
        world.is_some_and(|world| location_matches(location, world, at))
    };
    if let Some(location) = &predicate.location
        && !located(location, entity.pos)
    {
        return false;
    }
    if let Some(location) = &predicate.stepping_on
        && !located(location, at_block(entity.on_pos))
    {
        return false;
    }
    if let Some(location) = &predicate.movement_affected_by
        && !located(location, at_block(entity.movement_block))
    {
        return false;
    }
    if let Some(period) = predicate.periodic_tick
        && (period == 0 || entity.tick_count % period != 0)
    {
        return false;
    }
    if let Some(vehicle) = &predicate.vehicle
        && !entity
            .vehicle
            .as_deref()
            .is_some_and(|v| entity_matches(vehicle, v, world))
    {
        return false;
    }
    for (slot, matcher) in &predicate.equipment {
        let empty = ItemStack::EMPTY;
        let stack = entity.stack(*slot).unwrap_or(&empty);
        if !item_matches(matcher, stack) {
            return false;
        }
    }
    if let Some(player) = &predicate.player
        && !entity.player.is_some_and(|p| player_matches(player, &p))
    {
        return false;
    }
    if let Some(color) = predicate.sheep_color
        && entity.sheep.is_none_or(|(actual, _)| actual != color)
    {
        return false;
    }
    if let Some(sheared) = predicate.sheep_sheared
        && entity.sheep.is_none_or(|(_, actual)| actual != sheared)
    {
        return false;
    }
    if let Some((min, max)) = predicate.cube_size
        && !entity.cube_size.is_some_and(|size| {
            min.is_none_or(|min| size >= min) && max.is_none_or(|max| size <= max)
        })
    {
        return false;
    }
    if let Some(open) = predicate.fishing_in_open_water
        && entity.fishing_open_water != Some(open)
    {
        return false;
    }
    if let Some(expected) = predicate.raider
        && entity.raider != Some(expected)
    {
        return false;
    }
    if let Some(expected) = &predicate.mooshroom_variant
        && entity.mooshroom_variant != Some(expected.as_str())
    {
        return false;
    }
    if let Some(expected) = &predicate.frog_variant
        && entity.frog_variant != Some(expected.as_str())
    {
        return false;
    }
    if let Some(expected) = &predicate.chicken_variant
        && entity.chicken_variant != Some(expected.as_str())
    {
        return false;
    }
    true
}

fn flags_match(flags: &FlagsPredicate, entity: &EntityFacts) -> bool {
    let check = |expected: Option<bool>, actual: bool| expected.is_none_or(|e| e == actual);
    check(flags.on_ground, entity.on_ground)
        && check(flags.on_fire, entity.on_fire)
        && check(flags.sneaking, entity.crouching)
        && check(flags.sprinting, entity.sprinting)
        && check(flags.swimming, entity.swimming)
        && check(flags.flying, entity.flying())
        && check(flags.in_water, entity.in_water)
        && check(flags.fall_flying, entity.fall_flying)
        && check(flags.baby, entity.baby)
}

fn movement_matches(movement: &MovementPredicate, entity: &EntityFacts) -> bool {
    // `MovementPredicate.matches(Entity, …)`: the known movement (blocks per tick)
    // is scaled by 20 to blocks per second before every check.
    let m = entity.known_movement;
    let v = Vec3::new(m.x * 20.0, m.y * 20.0, m.z * 20.0);
    movement.x.matches(v.x)
        && movement.y.matches(v.y)
        && movement.z.matches(v.z)
        && movement
            .speed
            .matches_sqr(v.x * v.x + v.y * v.y + v.z * v.z)
        && movement.horizontal_speed.matches_sqr(v.x * v.x + v.z * v.z)
        && movement.vertical_speed.matches(v.y.abs())
        && movement.fall_distance.matches(entity.fall_distance)
}

fn player_matches(predicate: &PlayerPredicate, player: &PlayerFactsPart) -> bool {
    let input = player.input;
    let keys = [
        input.forward,
        input.backward,
        input.left,
        input.right,
        input.jump,
        input.sneak,
        input.sprint,
    ];
    predicate
        .input
        .iter()
        .zip(keys)
        .all(|(wanted, held)| wanted.is_none_or(|wanted| wanted == held))
        && predicate.level.matches(player.experience_level)
        && predicate.food_level.matches(player.food_level)
        && predicate
            .food_saturation
            .matches(f64::from(player.saturation))
        && predicate
            .game_modes
            .as_ref()
            .is_none_or(|modes| modes.contains(&player.game_mode))
}

/// `LocationPredicate.matches(level, x, y, z)`: the block there (loaded) and the sky.
fn location_matches(predicate: &LocationPredicate, world: &dyn BlockWorld, at: Vec3) -> bool {
    let pos = block_containing(at);
    if let Some(block) = &predicate.block
        && !(world.is_loaded(pos) && block_matches(block, world.state(pos)))
    {
        return false;
    }
    // `canSeeSky`, approximated by full sky light at the position.
    predicate
        .can_see_sky
        .is_none_or(|expected| expected == (crate::world::light::sky_light(world, pos) >= 15))
}

/// `BlockPos.containing(v)`: the block holding a point (floored).
#[allow(clippy::cast_possible_truncation)]
pub fn block_containing(v: Vec3) -> BlockPos {
    BlockPos::new(v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32)
}
