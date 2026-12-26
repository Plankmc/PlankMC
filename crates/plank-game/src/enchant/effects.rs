//! Enchantment effect components used in M10 (M10 design D34): the entity effects
//! (`ignite`, `damage_entity`, `change_item_damage`, `replace_disk`, `play_sound`, `all_of`;
//! the M10b ones decoded as [`EntityEffect::Deferred`]), the location effects (`attribute` plus
//! the entity effects), the `attributes` component, the block predicates of `replace_disk`, and
//! the post-attack results the melee resolver applies.
//!
//! M10b (design B44, B47): `explode` ([`ExplodeEffect`], Wind Burst's post-attack burst),
//! `apply_impulse` ([`ApplyImpulse`]) and `apply_exhaustion` are decoded with their fields
//! ([`DeferredEffect`]); the post-attack evaluation reports `explode`
//! ([`PostAttackEffect::Explode`]) and [`post_piercing_attack`] runs Lunge's
//! `post_piercing_attack` effects. The generic location and projectile appliers still skip
//! every deferred effect except `apply_mob_effect` ([`ApplyMobEffect`], Bane of Arthropods),
//! which the post-attack evaluation, the generic applier and the tick apply.

use std::collections::BTreeMap;

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemStack};
use plank_types::Vec3;
use serde_json::{Map, Value};

use super::condition::{EffectContext, EntityFacts, requirements_met};
use super::value::{DecodeError, EffectRandom, LevelBasedValue, float_to_int, type_of};
use crate::attribute::Operation;
use crate::entity::EntityRef;
use crate::fluids::state::FluidState;
use crate::living::damage::DamageSource;
use crate::loot::table::{IdSet, PropertyMatcher, decode_id_set, state_matchers};
use crate::world::events::Particle;
use crate::world::explosion::{
    BlockInteraction, ExplosionDamage, ExplosionParams, ExplosionVisuals,
};

/// Who a post-attack effect applies to, or whose item is enchanted (`EnchantmentTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostAttackTarget {
    /// The attacker.
    Attacker,
    /// The damaging entity (the projectile in M10b, the attacker in melee).
    DamagingEntity,
    /// The victim.
    Victim,
}

impl PostAttackTarget {
    /// Decodes `attacker`, `damaging_entity` or `victim`.
    pub fn decode(value: Option<&Value>) -> Result<Self, DecodeError> {
        match value.and_then(Value::as_str) {
            Some("attacker") => Ok(Self::Attacker),
            Some("damaging_entity") => Ok(Self::DamagingEntity),
            Some("victim") => Ok(Self::Victim),
            other => Err(format!("enchantment target {other:?}")),
        }
    }
}

/// One result of `doPostAttackEffects`, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum PostAttackEffect {
    /// `ignite` (Fire Aspect): set `target` on fire for `seconds`.
    Ignite {
        /// Who burns.
        target: PostAttackTarget,
        /// Seconds.
        seconds: f32,
    },
    /// `damage_entity` (Thorns): hurt `target` with `kind` for `amount`; the source's causing
    /// and direct entity is the enchanted item's owner (`owner`).
    DamageEntity {
        /// Who is hurt.
        target: PostAttackTarget,
        /// The `minecraft:damage_type` key.
        kind: String,
        /// The amount.
        amount: f32,
        /// Whose item carries the enchantment (the source's entity).
        owner: PostAttackTarget,
    },
    /// `change_item_damage` (Thorns): the enchanted item takes `amount` damage
    /// (`hurtAndBreak`, so through Unbreaking and spared in creative).
    ChangeItemDamage {
        /// The damage.
        amount: i32,
        /// Whose item: the victim's armor (Thorns) or the attacker's weapon.
        owner: PostAttackTarget,
        /// The slot the item is in.
        slot: EquipmentSlot,
    },
    /// `apply_mob_effect` (Bane of Arthropods): `target` gains the mob effect `effect`
    /// (`minecraft:mob_effect` registry id) for `duration` ticks at `amplifier`, drawn by
    /// [`ApplyMobEffect::roll`] in the official order.
    MobEffect {
        /// Who gains the effect.
        target: PostAttackTarget,
        /// The `minecraft:mob_effect` registry id.
        effect: u32,
        /// Ticks.
        duration: i32,
        /// Amplifier.
        amplifier: i32,
    },
    /// `explode` (Wind Burst, B44): an explosion at the affected entity's position plus the
    /// effect's offset; [`ExplodeEffect::params`] gives its parameters at `level`.
    Explode {
        /// Whose position is the centre (Wind Burst: the attacker).
        target: PostAttackTarget,
        /// The effect.
        effect: Box<ExplodeEffect>,
        /// The enchantment level.
        level: i32,
    },
}

/// A sound of `play_sound`: the event chosen by enchantment level.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundEffect {
    /// The `minecraft:sound_event` keys (the level picks one, clamped to the list).
    pub sounds: Vec<String>,
    /// The volume.
    pub volume: FloatSample,
    /// The pitch.
    pub pitch: FloatSample,
}

/// A float provider of a sound (`ConstantFloat`, `UniformFloat`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FloatSample {
    /// A constant.
    Constant(f32),
    /// `uniform`: `nextFloat × (max − min) + min`.
    Uniform {
        /// Inclusive minimum.
        min: f32,
        /// Exclusive maximum.
        max: f32,
    },
}

impl FloatSample {
    fn decode(value: &Value) -> Result<Self, DecodeError> {
        if let Some(number) = value.as_f64() {
            return Ok(Self::Constant(super::value::double_to_float(number)));
        }
        let object = value
            .as_object()
            .ok_or_else(|| format!("float provider {value}"))?;
        match type_of(object)? {
            "minecraft:constant" => Ok(Self::Constant(super::value::float(object, "value")?)),
            "minecraft:uniform" => Ok(Self::Uniform {
                min: super::value::float(object, "min_inclusive")?,
                max: super::value::float(object, "max_exclusive")?,
            }),
            other => Err(format!("unsupported float provider {other}")),
        }
    }

    /// `sample(random)`.
    pub fn sample(&self, random: &mut dyn super::value::EffectRandom) -> f32 {
        match *self {
            Self::Constant(value) => value,
            Self::Uniform { min, max } => {
                if min >= max {
                    min
                } else {
                    random.next_float() * (max - min) + min
                }
            }
        }
    }
}

/// A block predicate of `replace_disk` (`BlockPredicate`), at an offset from the tested
/// position.
#[derive(Debug, Clone, PartialEq)]
pub enum BlockTest {
    /// `all_of`.
    AllOf(Vec<BlockTest>),
    /// `any_of`.
    AnyOf(Vec<BlockTest>),
    /// `not`.
    Not(Box<BlockTest>),
    /// `true`.
    True,
    /// `matching_block_tag`.
    MatchingBlockTag {
        /// Offset.
        offset: [i32; 3],
        /// The `minecraft:block` tag (block indexes).
        tag: IdSet,
    },
    /// `matching_blocks`.
    MatchingBlocks {
        /// Offset.
        offset: [i32; 3],
        /// The blocks (block indexes, like the loot block matchers).
        blocks: IdSet,
    },
    /// `matching_fluids`.
    MatchingFluids {
        /// Offset.
        offset: [i32; 3],
        /// The `minecraft:fluid` registry ids.
        fluids: IdSet,
        /// Property matchers on the fluid state (`StatePropertiesPredicate`).
        state: BTreeMap<String, PropertyMatcher>,
    },
    /// `unobstructed`: no entity collides with the block placed there.
    Unobstructed {
        /// Offset.
        offset: [i32; 3],
    },
}

impl BlockTest {
    fn decode(value: &Value) -> Result<Self, DecodeError> {
        let object = value
            .as_object()
            .ok_or_else(|| format!("block predicate {value}"))?;
        let offset = offset(object)?;
        let list = |key: &str| -> Result<Vec<Self>, DecodeError> {
            object
                .get(key)
                .and_then(Value::as_array)
                .ok_or_else(|| format!("block predicate without {key}"))?
                .iter()
                .map(Self::decode)
                .collect()
        };
        Ok(match type_of(object)? {
            "minecraft:all_of" => {
                check_keys(object, &["type", "offset", "predicates"])?;
                Self::AllOf(list("predicates")?)
            }
            "minecraft:any_of" => {
                check_keys(object, &["type", "offset", "predicates"])?;
                Self::AnyOf(list("predicates")?)
            }
            "minecraft:not" => {
                check_keys(object, &["type", "offset", "predicate"])?;
                Self::Not(Box::new(Self::decode(
                    object.get("predicate").ok_or("not without predicate")?,
                )?))
            }
            "minecraft:true" => {
                check_keys(object, &["type", "offset"])?;
                Self::True
            }
            "minecraft:matching_block_tag" => {
                check_keys(object, &["type", "offset", "tag"])?;
                let name = object
                    .get("tag")
                    .and_then(Value::as_str)
                    .ok_or("matching_block_tag without tag")?;
                let name = name.strip_prefix('#').unwrap_or(name);
                Self::MatchingBlockTag {
                    offset,
                    tag: plank_data::tags::registry_tag("minecraft:block", name)
                        .map(IdSet::Tag)
                        .ok_or_else(|| format!("no block tag #{name}"))?,
                }
            }
            "minecraft:matching_blocks" => {
                check_keys(object, &["type", "offset", "blocks"])?;
                Self::MatchingBlocks {
                    offset,
                    blocks: decode_id_set(
                        object
                            .get("blocks")
                            .ok_or("matching_blocks without blocks")?,
                        "minecraft:block",
                    )?,
                }
            }
            "minecraft:matching_fluids" => {
                check_keys(object, &["type", "offset", "fluids", "state"])?;
                Self::MatchingFluids {
                    offset,
                    fluids: decode_id_set(
                        object
                            .get("fluids")
                            .ok_or("matching_fluids without fluids")?,
                        "minecraft:fluid",
                    )?,
                    state: state_matchers(object.get("state"))?,
                }
            }
            "minecraft:unobstructed" => {
                check_keys(object, &["type", "offset"])?;
                Self::Unobstructed { offset }
            }
            other => return Err(format!("unsupported block predicate {other}")),
        })
    }
}

/// Rejects a key the predicate's codec does not have: vanilla's codecs fail on unknown fields
/// instead of ignoring them.
fn check_keys(object: &Map<String, Value>, allowed: &[&str]) -> Result<(), DecodeError> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(format!("block predicate: unsupported key {key}")),
        None => Ok(()),
    }
}

/// Whether the properties of `fluid` satisfy a `StatePropertiesPredicate` (`state` of
/// `matching_fluids`).
pub(crate) fn fluid_properties_match(
    fluid: FluidState,
    matchers: &BTreeMap<String, PropertyMatcher>,
) -> bool {
    matchers.iter().all(|(name, matcher)| {
        let Some(value) = fluid_property(fluid, name) else {
            return false;
        };
        match matcher {
            PropertyMatcher::Exact(expected) => &value == expected,
            PropertyMatcher::Range { min, max } => {
                let rank =
                    |v: &str| -> i64 { v.parse().unwrap_or_else(|_| i64::from(v == "true")) };
                let current = rank(&value);
                min.as_deref().is_none_or(|m| current >= rank(m))
                    && max.as_deref().is_none_or(|m| current <= rank(m))
            }
        }
    })
}

/// One fluid state property by name, following 26.4's `FlowingFluid` properties (`source`,
/// `level`; the amount is the level).
fn fluid_property(fluid: FluidState, name: &str) -> Option<String> {
    match name {
        "source" => Some(fluid.is_source().to_string()),
        "level" => Some(fluid.amount.to_string()),
        _ => None,
    }
}

fn offset(object: &Map<String, Value>) -> Result<[i32; 3], DecodeError> {
    let Some(list) = object.get("offset") else {
        return Ok([0; 3]);
    };
    let list = list
        .as_array()
        .filter(|l| l.len() == 3)
        .ok_or_else(|| format!("offset {list}"))?;
    let mut out = [0; 3];
    for (slot, value) in out.iter_mut().zip(list) {
        *slot = value
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| format!("offset {value}"))?;
    }
    Ok(out)
}

/// `replace_disk` (Frost Walker).
#[derive(Debug, Clone, PartialEq)]
pub struct ReplaceDisk {
    /// The radius (truncated to an int).
    pub radius: LevelBasedValue,
    /// The height (truncated; only `min(height − 1, 0)` matters).
    pub height: LevelBasedValue,
    /// Offset of the centre from the entity's block.
    pub offset: [i32; 3],
    /// The test each position must pass.
    pub predicate: Option<BlockTest>,
    /// The state placed (a simple state provider).
    pub state: u16,
    /// The game event raised per placed block.
    pub game_event: Option<String>,
}

/// `replace_block`: the block at the entity's block plus `offset` is replaced by the
/// simple state when the predicate passes, then `game_event` is emitted there.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplaceBlock {
    /// Offset from the entity's block.
    pub offset: [i32; 3],
    /// The test the position must pass.
    pub predicate: Option<BlockTest>,
    /// The state placed (a simple state provider).
    pub state: u16,
    /// The game event raised when the block changed.
    pub game_event: Option<String>,
}

/// `set_block_properties`: the block at the entity's block plus `offset` gets
/// `properties` applied (unknown names and invalid values leave it unchanged), then
/// `game_event` is emitted there when it changed.
#[derive(Debug, Clone, PartialEq)]
pub struct SetBlockProperties {
    /// The property name/value pairs.
    pub properties: BTreeMap<String, String>,
    /// Offset from the entity's block.
    pub offset: [i32; 3],
    /// The game event raised when the block changed.
    pub game_event: Option<String>,
}

/// `EnchantmentEntityEffect`.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityEffect {
    /// `all_of`.
    AllOf(Vec<EntityEffect>),
    /// `ignite`: seconds.
    Ignite(LevelBasedValue),
    /// `damage_entity`.
    DamageEntity {
        /// Minimum damage.
        min: LevelBasedValue,
        /// Maximum damage.
        max: LevelBasedValue,
        /// The `minecraft:damage_type` key.
        kind: String,
    },
    /// `change_item_damage`.
    ChangeItemDamage(LevelBasedValue),
    /// `replace_disk`.
    ReplaceDisk(ReplaceDisk),
    /// `replace_block`.
    ReplaceBlock(ReplaceBlock),
    /// `set_block_properties`.
    SetBlockProperties(SetBlockProperties),
    /// `play_sound`.
    PlaySound(SoundEffect),
    /// `spawn_particles` (Soul Speed's soul particles).
    SpawnParticles(SpawnParticlesEffect),
    /// `run_function`: a no-op (known difference).
    NoOp(String),
    /// `summon_entity` (Channeling's bolt; applied by [`super::summon`], M11c1 LT).
    SummonEntity(SummonEntity),
    /// The M10b effects the generic appliers skip: `explode`, `apply_impulse` and
    /// `apply_exhaustion` with their fields (the post-attack and post-piercing evaluations
    /// read them), and `apply_mob_effect` (the post-attack evaluation and the generic
    /// applier read it).
    Deferred(DeferredEffect),
}

/// Where a `spawn_particles` coordinate comes from (`PositionSource`): the entity's
/// position, or anywhere in its bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PositionKind {
    EntityPosition,
    InBoundingBox,
}

/// One coordinate source of `spawn_particles`: `type`, `offset` (0) and `scale` (1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParticlePosition {
    kind: PositionKind,
    offset: f32,
    scale: f32,
}

impl ParticlePosition {
    #[allow(clippy::float_cmp, reason = "vanilla's exact scale != 1.0F check")]
    fn decode(value: Option<&Value>, key: &str) -> Result<Self, DecodeError> {
        let object = value
            .and_then(Value::as_object)
            .ok_or_else(|| format!("spawn_particles without {key}"))?;
        let kind = match type_of(object)? {
            // The position source type is a bare serialized name (no namespace).
            "entity_position" => PositionKind::EntityPosition,
            "in_bounding_box" => PositionKind::InBoundingBox,
            other => return Err(format!("spawn_particles position {other}")),
        };
        let offset = match object.get("offset") {
            Some(value) => value
                .as_f64()
                .map(super::value::double_to_float)
                .ok_or("spawn_particles offset: expected a number")?,
            None => 0.0,
        };
        let scale = match object.get("scale") {
            Some(value) => value
                .as_f64()
                .map(super::value::double_to_float)
                .ok_or("spawn_particles scale: expected a number")?,
            None => 1.0,
        };
        if scale <= 0.0 {
            return Err("spawn_particles scale must be positive".to_owned());
        }
        if kind == PositionKind::EntityPosition && scale != 1.0 {
            return Err("spawn_particles: an entity position cannot be scaled".to_owned());
        }
        Ok(Self {
            kind,
            offset,
            scale,
        })
    }

    /// `getCoordinate(position, centre, span)`: the entity position, or the centre plus
    /// `(nextDouble − 0.5) × span × scale`; then the offset.
    fn coordinate(
        &self,
        position: f64,
        centre: f64,
        span: f32,
        random: &mut dyn super::value::EffectRandom,
    ) -> f64 {
        let base = match self.kind {
            PositionKind::EntityPosition => position,
            PositionKind::InBoundingBox => {
                centre + (random.next_double() - 0.5) * f64::from(span * self.scale)
            }
        };
        base + f64::from(self.offset)
    }
}

/// One velocity source of `spawn_particles` (`VelocitySource`): the entity's movement on
/// the axis times `movement_scale`, plus the `base` sample.
#[derive(Debug, Clone, PartialEq)]
pub struct ParticleVelocity {
    movement_scale: f32,
    base: FloatSample,
}

impl ParticleVelocity {
    fn decode(value: Option<&Value>, key: &str) -> Result<Self, DecodeError> {
        let object = value
            .and_then(Value::as_object)
            .ok_or_else(|| format!("spawn_particles without {key}"))?;
        Ok(Self {
            movement_scale: match object.get("movement_scale") {
                Some(value) => value
                    .as_f64()
                    .map(super::value::double_to_float)
                    .ok_or("spawn_particles movement_scale: expected a number")?,
                None => 0.0,
            },
            base: match object.get("base") {
                Some(value) => FloatSample::decode(value)?,
                None => FloatSample::Constant(0.0),
            },
        })
    }

    /// `getVelocity(movement)`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the packet's float velocity"
    )]
    fn velocity(&self, movement: f64, random: &mut dyn super::value::EffectRandom) -> f32 {
        (movement * f64::from(self.movement_scale) + f64::from(self.base.sample(random))) as f32
    }
}

/// `SpawnParticlesEffect` (Soul Speed): a particle (an option-less type or a block state),
/// the horizontal and vertical position and velocity sources and the `speed` sample.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnParticlesEffect {
    particle: Particle,
    horizontal_position: ParticlePosition,
    vertical_position: ParticlePosition,
    horizontal_velocity: ParticleVelocity,
    vertical_velocity: ParticleVelocity,
    speed: FloatSample,
}

/// A `spawn_particles` particle option: a bare type name, an object with only `type` (an
/// option-less particle), or `minecraft:block` with its `block_state`. Any other option
/// Plank does not model is refused.
fn spawn_particle(value: Option<&Value>) -> Result<Particle, DecodeError> {
    let simple = |name: &str| -> Result<Particle, DecodeError> {
        plank_items::registry::id_of("minecraft:particle_type", name)
            .map(Particle::Simple)
            .ok_or_else(|| format!("spawn_particles: no particle type {name}"))
    };
    match value {
        Some(Value::String(name)) => simple(name),
        Some(Value::Object(object)) => {
            let ty = type_of(object)?;
            if ty == "minecraft:block" {
                Ok(Particle::Block(simple_state(
                    object
                        .get("block_state")
                        .ok_or("block particle without block_state")?,
                )?))
            } else if object.len() == 1 {
                simple(ty)
            } else {
                Err(format!("unsupported spawn_particles particle {ty}"))
            }
        }
        other => Err(format!("spawn_particles particle {other:?}")),
    }
}

impl SpawnParticlesEffect {
    fn decode(object: &Map<String, Value>) -> Result<Self, DecodeError> {
        Ok(Self {
            particle: spawn_particle(object.get("particle"))?,
            horizontal_position: ParticlePosition::decode(
                object.get("horizontal_position"),
                "horizontal_position",
            )?,
            vertical_position: ParticlePosition::decode(
                object.get("vertical_position"),
                "vertical_position",
            )?,
            horizontal_velocity: ParticleVelocity::decode(
                object.get("horizontal_velocity"),
                "horizontal_velocity",
            )?,
            vertical_velocity: ParticleVelocity::decode(
                object.get("vertical_velocity"),
                "vertical_velocity",
            )?,
            speed: match object.get("speed") {
                Some(value) => FloatSample::decode(value)?,
                None => FloatSample::Constant(0.0),
            },
        })
    }

    /// `SpawnParticlesEffect.apply` for the entity of `facts` at its position: the
    /// particle, the position, the velocity on each axis and the speed, drawn in the
    /// official order (x position, y position, z position, x velocity, y velocity, z
    /// velocity, speed sample).
    pub fn spawn(
        &self,
        facts: &EntityFacts,
        random: &mut dyn super::value::EffectRandom,
    ) -> (Particle, [f64; 3], [f32; 3], f32) {
        let movement = facts.known_movement;
        let x =
            self.horizontal_position
                .coordinate(facts.pos.x, facts.pos.x, facts.bb_width, random);
        let y = self.vertical_position.coordinate(
            facts.pos.y,
            facts.pos.y + f64::from(facts.bb_height / 2.0),
            facts.bb_height,
            random,
        );
        let z =
            self.horizontal_position
                .coordinate(facts.pos.z, facts.pos.z, facts.bb_width, random);
        let velocity = [
            self.horizontal_velocity.velocity(movement.x, random),
            self.vertical_velocity.velocity(movement.y, random),
            self.horizontal_velocity.velocity(movement.z, random),
        ];
        (
            self.particle,
            [x, y, z],
            velocity,
            self.speed.sample(random),
        )
    }
}

/// `summon_entity`: the entity types one is drawn from and `join_team`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummonEntity {
    /// The `minecraft:entity_type` ids of the holder set (a tag is not resolved).
    pub entities: Vec<String>,
    /// `join_team` (teams are not modelled).
    pub join_team: bool,
}

impl SummonEntity {
    fn decode(object: &Map<String, Value>) -> Result<Self, DecodeError> {
        let entities = match object.get("entity") {
            Some(Value::String(name)) => vec![name.clone()],
            Some(Value::Array(list)) => list
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| format!("summon_entity entity {v}"))
                })
                .collect::<Result<_, _>>()?,
            other => return Err(format!("summon_entity entity {other:?}")),
        };
        Ok(Self {
            entities,
            join_team: object
                .get("join_team")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
}

/// An entity effect only some evaluations apply (see [`EntityEffect::Deferred`]).
#[derive(Debug, Clone, PartialEq)]
pub enum DeferredEffect {
    /// `explode` (Wind Burst).
    Explode(Box<ExplodeEffect>),
    /// `apply_impulse` (Lunge).
    ApplyImpulse(ApplyImpulse),
    /// `apply_exhaustion`: the amount (Lunge).
    ApplyExhaustion(LevelBasedValue),
    /// `apply_mob_effect` (Bane of Arthropods): the effect set and the level-based ranges
    /// [`ApplyMobEffect::roll`] draws from.
    ApplyMobEffect(ApplyMobEffect),
}

/// `ExplodeEffect`: an explosion at the affected entity (B44; `wind_burst.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct ExplodeEffect {
    /// `attribute_to_user`: the entity is the explosion's source (Wind Burst: no).
    pub attribute_to_user: bool,
    /// `damage_type` (a `minecraft:damage_type` key): the explosion damages entities.
    pub damage_type: Option<String>,
    /// `knockback_multiplier` (absent: 1.0).
    pub knockback_multiplier: Option<LevelBasedValue>,
    /// `immune_blocks`: the block tag (without `#`) whose blocks the explosion cannot affect.
    pub immune_blocks: Option<&'static str>,
    /// `offset` from the entity's position.
    pub offset: Vec3,
    /// `radius`.
    pub radius: LevelBasedValue,
    /// `create_fire`.
    pub create_fire: bool,
    /// `block_interaction`.
    pub block_interaction: BlockInteraction,
    /// `small_particle`, `large_particle` and `sound` (registry keys), and whether
    /// `block_particles` is non-empty.
    pub visuals: ExplosionVisuals,
}

/// The `&'static` key of `name` in the static registry `registry`.
fn static_key(registry: &str, name: &str) -> Result<&'static str, DecodeError> {
    let entries = plank_data::registry::static_registry(registry)
        .ok_or_else(|| format!("no registry {registry}"))?;
    entries
        .id_of(name)
        .and_then(|id| entries.entry(id))
        .ok_or_else(|| format!("{registry}: unknown {name}"))
}

/// A particle option's type (`"minecraft:x"` or `{"type": "minecraft:x", ...}`).
fn particle_type(value: Option<&Value>) -> Result<&'static str, DecodeError> {
    let name = match value {
        Some(Value::String(name)) => name.as_str(),
        Some(Value::Object(object)) => object
            .get("type")
            .and_then(Value::as_str)
            .ok_or("a particle without type")?,
        other => return Err(format!("particle {other:?}")),
    };
    static_key("minecraft:particle_type", name)
}

/// A three-double list of `object[key]`.
fn vector(object: &Map<String, Value>, key: &str) -> Result<Option<Vec3>, DecodeError> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let list = value
        .as_array()
        .filter(|list| list.len() == 3)
        .ok_or_else(|| format!("{key}: {value}"))?;
    let mut out = [0.0; 3];
    for (slot, item) in out.iter_mut().zip(list) {
        *slot = item.as_f64().ok_or_else(|| format!("{key}: {item}"))?;
    }
    Ok(Some(Vec3::new(out[0], out[1], out[2])))
}

impl ExplodeEffect {
    fn decode(object: &Map<String, Value>) -> Result<Self, DecodeError> {
        let immune_blocks = match object.get("immune_blocks").and_then(Value::as_str) {
            Some(tag) => {
                let name = tag.strip_prefix('#').unwrap_or(tag);
                Some(
                    plank_data::tags::registry_tag("minecraft:block", name)
                        .map(|tag| tag.name)
                        .ok_or_else(|| format!("explode: no block tag {tag}"))?,
                )
            }
            None => None,
        };
        let block_interaction = match object.get("block_interaction").and_then(Value::as_str) {
            Some("none") => BlockInteraction::Keep,
            Some("trigger") => BlockInteraction::TriggerBlock,
            // `block`, `mob` and `tnt` follow their decay game rules in vanilla; no vanilla
            // enchantment uses them.
            Some("block" | "mob" | "tnt") => BlockInteraction::DestroyWithDecay,
            other => return Err(format!("explode: block_interaction {other:?}")),
        };
        let sound = object
            .get("sound")
            .and_then(Value::as_str)
            .ok_or("explode without a sound")?;
        Ok(Self {
            attribute_to_user: object
                .get("attribute_to_user")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            damage_type: object
                .get("damage_type")
                .and_then(Value::as_str)
                .map(str::to_owned),
            knockback_multiplier: object
                .get("knockback_multiplier")
                .map(LevelBasedValue::decode)
                .transpose()?,
            immune_blocks,
            offset: vector(object, "offset")?.unwrap_or(Vec3::new(0.0, 0.0, 0.0)),
            radius: LevelBasedValue::decode(object.get("radius").ok_or("explode without radius")?)?,
            create_fire: object
                .get("create_fire")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            block_interaction,
            visuals: ExplosionVisuals {
                small: particle_type(object.get("small_particle"))?,
                large: particle_type(object.get("large_particle"))?,
                block_particles: object
                    .get("block_particles")
                    .and_then(Value::as_array)
                    .is_some_and(|list| !list.is_empty()),
                sound: static_key("minecraft:sound_event", sound)?,
            },
        })
    }

    /// `ExplodeEffect.apply` at enchantment `level` for `entity` at `position`: the centre is
    /// the position plus the offset; the explosion's source is the entity only with
    /// `attribute_to_user`; `SimpleExplosionDamageCalculator` (entities damaged only with a
    /// damage type, the knockback multiplier, the immune blocks, flying players spared its
    /// knockback); the radius at least 0. It never sets a wind-charge impulse: its source is
    /// not a wind charge (vanilla's `onExplosionHit`; Wind Burst's attacker gets no impulse
    /// context from its own burst, so design B29's "Wind Burst grace 10" does not apply).
    pub fn params(&self, level: i32, entity: EntityRef, position: Vec3) -> ExplosionParams {
        let center = Vec3::new(
            position.x + self.offset.x,
            position.y + self.offset.y,
            position.z + self.offset.z,
        );
        let user = self.attribute_to_user.then_some(entity);
        let damage_source = self.damage_type.as_ref().map(|kind| DamageSource {
            kind: kind.clone(),
            direct: user,
            causing: user,
            position: user.is_none().then_some(center),
        });
        ExplosionParams {
            center,
            radius: self.radius.calculate(level).max(0.0),
            fire: self.create_fire,
            interaction: self.block_interaction,
            source: user,
            damage_source,
            damage: ExplosionDamage {
                damages_entities: self.damage_type.is_some(),
                knockback_multiplier: self
                    .knockback_multiplier
                    .as_ref()
                    .map_or(1.0, |value| value.calculate(level)),
                immune_blocks: self.immune_blocks,
                spares_flying_players: true,
                used_portal: false,
                spares_rails: false,
                resistance_override: None,
            },
            particles: self.visuals,
            sets_impulse: false,
            indirect_source: None,
        }
    }
}

/// `Math.round` of a float: `⌊v + 0.5⌋`, saturating like Java's `(int)` (NaN is 0).
#[allow(clippy::cast_possible_truncation, reason = "Java Math.round")]
fn java_round(value: f32) -> i32 {
    (value + 0.5).floor() as i32
}

/// `ApplyMobEffect` (Bane of Arthropods): one effect drawn from `to_apply`, a duration in
/// seconds between the level-based bounds and an amplifier between its bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyMobEffect {
    /// The `minecraft:mob_effect` holder set.
    pub to_apply: IdSet,
    /// Minimum duration, seconds.
    pub min_duration: LevelBasedValue,
    /// Maximum duration, seconds.
    pub max_duration: LevelBasedValue,
    /// Minimum amplifier.
    pub min_amplifier: LevelBasedValue,
    /// Maximum amplifier.
    pub max_amplifier: LevelBasedValue,
}

impl ApplyMobEffect {
    fn decode(object: &Map<String, Value>) -> Result<Self, DecodeError> {
        let lbv = |key: &str| -> Result<LevelBasedValue, DecodeError> {
            object
                .get(key)
                .ok_or_else(|| format!("apply_mob_effect without {key}"))
                .and_then(LevelBasedValue::decode)
        };
        Ok(Self {
            to_apply: decode_id_set(
                object
                    .get("to_apply")
                    .ok_or("apply_mob_effect without to_apply")?,
                "minecraft:mob_effect",
            )?,
            min_duration: lbv("min_duration")?,
            max_duration: lbv("max_duration")?,
            min_amplifier: lbv("min_amplifier")?,
            max_amplifier: lbv("max_amplifier")?,
        })
    }

    /// `ApplyMobEffect.apply`'s draws at `level`, in the official order: the effect
    /// (`getRandomElement`: `nextInt(size)`, even for one; an empty set draws nothing), the
    /// duration (`round(randomBetween(min, max) × 20)` ticks), then the amplifier
    /// (`max(0, round(randomBetween(min, max)))`). The effect id, ticks and amplifier.
    pub fn roll<R: super::value::EffectRandom + ?Sized>(
        &self,
        level: i32,
        random: &mut R,
    ) -> Option<(u32, i32, i32)> {
        let ids: &[u32] = match &self.to_apply {
            IdSet::Tag(tag) => tag.ids,
            IdSet::Ids(ids) => ids,
        };
        if ids.is_empty() {
            return None;
        }
        let bound = i32::try_from(ids.len()).ok()?;
        let index = usize::try_from(random.next_int_bounded(bound)).ok()?;
        let effect = *ids.get(index)?;
        let seconds = random.next_float()
            * (self.max_duration.calculate(level) - self.min_duration.calculate(level))
            + self.min_duration.calculate(level);
        let duration = java_round(seconds * 20.0);
        let amplifier = java_round(
            random.next_float()
                * (self.max_amplifier.calculate(level) - self.min_amplifier.calculate(level))
                + self.min_amplifier.calculate(level),
        )
        .max(0);
        Some((effect, duration, amplifier))
    }
}

/// `ApplyEntityImpulse` (Lunge, B47): `direction` rotated by the entity's look, scaled per
/// axis by `coordinate_scale` and by `magnitude`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyImpulse {
    /// `direction` (in the entity's look frame).
    pub direction: Vec3,
    /// `coordinate_scale`.
    pub coordinate_scale: Vec3,
    /// `magnitude`.
    pub magnitude: LevelBasedValue,
}

impl ApplyImpulse {
    fn decode(object: &Map<String, Value>) -> Result<Self, DecodeError> {
        Ok(Self {
            direction: vector(object, "direction")?.ok_or("apply_impulse without direction")?,
            coordinate_scale: vector(object, "coordinate_scale")?
                .ok_or("apply_impulse without coordinate_scale")?,
            magnitude: LevelBasedValue::decode(
                object
                    .get("magnitude")
                    .ok_or("apply_impulse without magnitude")?,
            )?,
        })
    }

    /// The impulse at `level` for an entity looking at `pitch` and `yaw` (degrees): the float
    /// look quaternion (`rotationY(−yaw)` then `rotateX(pitch)`, as `getLookQuaternion`)
    /// rotates the direction, then the coordinate scale and the magnitude apply.
    pub fn impulse(&self, level: i32, pitch: f32, yaw: f32) -> Vec3 {
        let to_radians = std::f32::consts::PI / 180.0;
        let half_y = -yaw * to_radians * 0.5;
        let half_x = pitch * to_radians * 0.5;
        let (sy, cy) = (half_y.sin(), half_y.cos());
        let (sx, cx) = (half_x.sin(), half_x.cos());
        // rotationY = (0, sy, 0, cy); rotateX multiplies it by (sx, 0, 0, cx).
        let (qx, qy, qz, qw) = (cy * sx, sy * cx, -sy * sx, cy * cx);
        let (xx, yy, zz, ww) = (qx * qx, qy * qy, qz * qz, qw * qw);
        let (xy, xz, yz) = (qx * qy, qx * qz, qy * qz);
        let (xw, yw, zw) = (qx * qw, qy * qw, qz * qw);
        let k = 1.0 / (xx + yy + zz + ww);
        let d = self.direction;
        let row =
            |a: f32, b: f32, c: f32| f64::from(a) * d.x + f64::from(b) * d.y + f64::from(c) * d.z;
        let rotated = Vec3::new(
            row(
                (xx - yy - zz + ww) * k,
                2.0 * (xy - zw) * k,
                2.0 * (xz + yw) * k,
            ),
            row(
                2.0 * (xy + zw) * k,
                (yy - xx - zz + ww) * k,
                2.0 * (yz - xw) * k,
            ),
            row(
                2.0 * (xz - yw) * k,
                2.0 * (yz + xw) * k,
                (zz - xx - yy + ww) * k,
            ),
        );
        let magnitude = f64::from(self.magnitude.calculate(level));
        let s = self.coordinate_scale;
        Vec3::new(
            rotated.x * s.x * magnitude,
            rotated.y * s.y * magnitude,
            rotated.z * s.z * magnitude,
        )
    }
}

/// One result of `doPostPiercingAttackEffects` (B47, Lunge), in order.
#[derive(Debug, Clone, PartialEq)]
pub enum PiercingEffect {
    /// `change_item_damage` on the weapon in the main hand.
    ItemDamage(i32),
    /// `apply_exhaustion` on a player.
    Exhaustion(f32),
    /// `apply_impulse`: added to the motion (sent to a player at once), impulse grace 10.
    Impulse(Vec3),
    /// `play_sound` at the user to everyone in range.
    Sound {
        /// The `minecraft:sound_event` key.
        sound: String,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
    },
}

/// `EnchantmentHelper.doPostPiercingAttackEffects` of `user` with `weapon` in the main hand
/// (B47): every main-hand enchantment's `post_piercing_attack` effects whose requirements hold
/// in the entity context of `user` (`this` = the user, origin its position); `rotation` is the
/// user's (pitch, yaw) for impulses. `random` draws the requirements and the sound samples
/// (the entity random).
pub fn post_piercing_attack(
    weapon: &ItemStack,
    user: &EntityFacts,
    rotation: (f32, f32),
    random: &mut dyn EffectRandom,
) -> Vec<PiercingEffect> {
    let mut out = Vec::new();
    if weapon.is_empty() {
        return out;
    }
    for (enchantment, level) in super::item_enchantments(weapon) {
        if !enchantment.matching_slot(EquipmentSlot::Mainhand) {
            continue;
        }
        for entry in enchantment.entity_effects("post_piercing_attack") {
            let ctx = EffectContext {
                this: Some(user),
                origin: Some(user.pos),
                ..EffectContext::new(level)
            };
            if requirements_met(entry.requirements.as_ref(), &ctx, random) {
                let item = PiercingItem {
                    weapon,
                    user,
                    level,
                    rotation,
                };
                piercing_effect(&entry.effect, &item, random, &mut out);
            }
        }
    }
    out
}

/// What one post-piercing effect reads.
struct PiercingItem<'a> {
    weapon: &'a ItemStack,
    user: &'a EntityFacts,
    level: i32,
    rotation: (f32, f32),
}

fn piercing_effect(
    effect: &EntityEffect,
    item: &PiercingItem<'_>,
    random: &mut dyn EffectRandom,
    out: &mut Vec<PiercingEffect>,
) {
    let level = item.level;
    match effect {
        EntityEffect::AllOf(effects) => {
            for effect in effects {
                piercing_effect(effect, item, random, out);
            }
        }
        EntityEffect::ChangeItemDamage(amount) => {
            if item.weapon.max_damage().is_some() && item.weapon.has(ComponentType::DAMAGE) {
                out.push(PiercingEffect::ItemDamage(float_to_int(
                    amount.calculate(level),
                )));
            }
        }
        EntityEffect::Deferred(DeferredEffect::ApplyExhaustion(amount)) => {
            if item.user.player.is_some() {
                out.push(PiercingEffect::Exhaustion(amount.calculate(level)));
            }
        }
        EntityEffect::Deferred(DeferredEffect::ApplyImpulse(impulse)) => {
            let (pitch, yaw) = item.rotation;
            out.push(PiercingEffect::Impulse(impulse.impulse(level, pitch, yaw)));
        }
        EntityEffect::PlaySound(sound) if !item.user.silent && !sound.sounds.is_empty() => {
            let last = sound.sounds.len() - 1;
            let index = usize::try_from(level - 1).unwrap_or(0).min(last);
            let volume = sound.volume.sample(random);
            let pitch = sound.pitch.sample(random);
            out.push(PiercingEffect::Sound {
                sound: sound.sounds[index].clone(),
                volume,
                pitch,
            });
        }
        _ => {}
    }
}

/// Decodes a `replace_block` effect.
fn decode_replace_block(object: &Map<String, Value>) -> Result<ReplaceBlock, DecodeError> {
    Ok(ReplaceBlock {
        offset: offset(object)?,
        predicate: object.get("predicate").map(BlockTest::decode).transpose()?,
        state: simple_state(object.get("block_state").ok_or("no block_state")?)?,
        game_event: object
            .get("trigger_game_event")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// Decodes a `set_block_properties` effect.
fn decode_set_block_properties(
    object: &Map<String, Value>,
) -> Result<SetBlockProperties, DecodeError> {
    let raw = object
        .get("properties")
        .and_then(Value::as_object)
        .ok_or("set_block_properties without properties")?;
    let mut properties = BTreeMap::new();
    for (name, value) in raw {
        let value = value
            .as_str()
            .ok_or("set_block_properties: expected a string value")?;
        properties.insert(name.clone(), value.to_owned());
    }
    Ok(SetBlockProperties {
        properties,
        offset: offset(object)?,
        game_event: object
            .get("trigger_game_event")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

impl EntityEffect {
    /// Decodes an entity effect.
    pub fn decode(value: &Value) -> Result<Self, DecodeError> {
        let object = value
            .as_object()
            .ok_or_else(|| format!("entity effect {value}"))?;
        let lbv = |key: &str| -> Result<LevelBasedValue, DecodeError> {
            object
                .get(key)
                .ok_or_else(|| format!("entity effect without {key}"))
                .and_then(LevelBasedValue::decode)
        };
        let ty = type_of(object)?;
        Ok(match ty {
            "minecraft:all_of" => Self::AllOf(
                object
                    .get("effects")
                    .and_then(Value::as_array)
                    .ok_or("all_of without effects")?
                    .iter()
                    .map(Self::decode)
                    .collect::<Result<_, _>>()?,
            ),
            "minecraft:ignite" => Self::Ignite(lbv("duration")?),
            "minecraft:damage_entity" => Self::DamageEntity {
                min: lbv("min_damage")?,
                max: lbv("max_damage")?,
                kind: object
                    .get("damage_type")
                    .and_then(Value::as_str)
                    .ok_or("damage_entity without damage_type")?
                    .to_owned(),
            },
            "minecraft:change_item_damage" => Self::ChangeItemDamage(lbv("amount")?),
            "minecraft:replace_disk" => Self::ReplaceDisk(ReplaceDisk {
                radius: lbv("radius")?,
                height: lbv("height")?,
                offset: offset(object)?,
                predicate: object.get("predicate").map(BlockTest::decode).transpose()?,
                state: simple_state(object.get("block_state").ok_or("no block_state")?)?,
                game_event: object
                    .get("trigger_game_event")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }),
            "minecraft:play_sound" => Self::PlaySound(SoundEffect {
                sounds: match object.get("sound") {
                    Some(Value::String(name)) => vec![name.clone()],
                    Some(Value::Array(list)) => list
                        .iter()
                        .map(|s| {
                            s.as_str()
                                .map(str::to_owned)
                                .ok_or_else(|| format!("sound {s}"))
                        })
                        .collect::<Result<_, _>>()?,
                    other => return Err(format!("play_sound sound {other:?}")),
                },
                volume: FloatSample::decode(object.get("volume").ok_or("no volume")?)?,
                pitch: FloatSample::decode(object.get("pitch").ok_or("no pitch")?)?,
            }),
            "minecraft:spawn_particles" => {
                Self::SpawnParticles(SpawnParticlesEffect::decode(object)?)
            }
            "minecraft:run_function" => Self::NoOp(ty.to_owned()),
            "minecraft:summon_entity" => Self::SummonEntity(SummonEntity::decode(object)?),
            "minecraft:explode" => Self::Deferred(DeferredEffect::Explode(Box::new(
                ExplodeEffect::decode(object)?,
            ))),
            "minecraft:apply_impulse" => {
                Self::Deferred(DeferredEffect::ApplyImpulse(ApplyImpulse::decode(object)?))
            }
            "minecraft:apply_exhaustion" => {
                Self::Deferred(DeferredEffect::ApplyExhaustion(lbv("amount")?))
            }
            "minecraft:apply_mob_effect" => Self::Deferred(DeferredEffect::ApplyMobEffect(
                ApplyMobEffect::decode(object)?,
            )),
            "minecraft:replace_block" => Self::ReplaceBlock(decode_replace_block(object)?),
            "minecraft:set_block_properties" => {
                Self::SetBlockProperties(decode_set_block_properties(object)?)
            }
            other => return Err(format!("unsupported entity effect {other}")),
        })
    }
}

/// A `simple_state_provider` (or a bare state object): the state it always gives.
fn simple_state(value: &Value) -> Result<u16, DecodeError> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("state provider {value}"))?;
    let state = match object.get("type").and_then(Value::as_str) {
        Some("minecraft:simple_state_provider") => object
            .get("state")
            .and_then(Value::as_object)
            .ok_or("simple_state_provider without state")?,
        Some(other) => return Err(format!("unsupported state provider {other}")),
        None => object,
    };
    let name = state
        .get("Name")
        .or_else(|| state.get("id"))
        .and_then(Value::as_str)
        .ok_or("state without a name")?;
    let mut id =
        plank_data::blocks::default_state(name).ok_or_else(|| format!("no block {name}"))?;
    if let Some(properties) = state.get("Properties").or_else(|| state.get("properties")) {
        for (key, value) in properties
            .as_object()
            .ok_or("state properties: expected an object")?
        {
            let value = value.as_str().ok_or("state property: expected a string")?;
            id = crate::blocks::families::state::with(id, key, value);
            if crate::blocks::families::state::get(id, key) != Some(value) {
                return Err(format!("{name}: no property {key}={value}"));
            }
        }
    }
    Ok(id)
}

/// `EnchantmentAttributeEffect`: an `attributes` entry, or the `attribute` location effect.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeEffect {
    /// The modifier id before the slot suffix (`minecraft:enchantment.soul_speed`).
    pub id: String,
    /// The `minecraft:attribute` key.
    pub attribute: String,
    /// The amount.
    pub amount: LevelBasedValue,
    /// The operation.
    pub operation: Operation,
}

impl AttributeEffect {
    /// Decodes an attribute effect (`id`, `attribute`, `amount`, `operation`).
    pub fn decode(value: &Value) -> Result<Self, DecodeError> {
        let object = value
            .as_object()
            .ok_or_else(|| format!("attribute effect {value}"))?;
        let text = |key: &str| -> Result<String, DecodeError> {
            object
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("attribute effect without {key}"))
        };
        Ok(Self {
            id: text("id")?,
            attribute: text("attribute")?,
            amount: LevelBasedValue::decode(object.get("amount").ok_or("no amount")?)?,
            operation: match text("operation")?.as_str() {
                "add_value" => Operation::AddValue,
                "add_multiplied_base" => Operation::AddMultipliedBase,
                "add_multiplied_total" => Operation::AddMultipliedTotal,
                other => return Err(format!("attribute operation {other}")),
            },
        })
    }

    /// `getModifier(level, slot)`: the id suffixed with `/<slot name>`.
    pub fn modifier(&self, level: i32, slot_name: &str) -> crate::attribute::AttributeModifier {
        crate::attribute::AttributeModifier {
            id: format!("{}/{slot_name}", self.id),
            amount: f64::from(self.amount.calculate(level)),
            operation: self.operation,
        }
    }
}

/// `EnchantmentLocationBasedEffect`.
#[derive(Debug, Clone, PartialEq)]
pub enum LocationEffect {
    /// `all_of`.
    AllOf(Vec<LocationEffect>),
    /// `attribute`: a transient modifier while active.
    Attribute(AttributeEffect),
    /// An entity effect, applied on every location change while the requirements hold.
    Entity(EntityEffect),
}

impl LocationEffect {
    /// Decodes a location effect.
    pub fn decode(value: &Value) -> Result<Self, DecodeError> {
        let object = value
            .as_object()
            .ok_or_else(|| format!("location effect {value}"))?;
        Ok(match type_of(object)? {
            "minecraft:all_of" => Self::AllOf(
                object
                    .get("effects")
                    .and_then(Value::as_array)
                    .ok_or("all_of without effects")?
                    .iter()
                    .map(Self::decode)
                    .collect::<Result<_, _>>()?,
            ),
            "minecraft:attribute" => Self::Attribute(AttributeEffect::decode(value)?),
            _ => Self::Entity(EntityEffect::decode(value)?),
        })
    }
}
