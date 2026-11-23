//! Enchantment effect components used in M10 (M10 design D34): the entity effects
//! (`ignite`, `damage_entity`, `change_item_damage`, `replace_disk`, `play_sound`, `all_of`;
//! `explode`, `apply_impulse` and the other M10b ones decoded as [`EntityEffect::Deferred`]),
//! the location effects (`attribute` plus the entity effects), the `attributes` component, the
//! block predicates of `replace_disk`, and the post-attack results the melee resolver applies.

use plank_items::components::equippable::EquipmentSlot;
use serde_json::{Map, Value};

use super::value::{DecodeError, LevelBasedValue, type_of};
use crate::attribute::Operation;
use crate::loot::table::{IdSet, decode_id_set};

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
            "minecraft:all_of" => Self::AllOf(list("predicates")?),
            "minecraft:any_of" => Self::AnyOf(list("predicates")?),
            "minecraft:not" => Self::Not(Box::new(Self::decode(
                object.get("predicate").ok_or("not without predicate")?,
            )?)),
            "minecraft:true" => Self::True,
            "minecraft:matching_block_tag" => {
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
            "minecraft:matching_blocks" => Self::MatchingBlocks {
                offset,
                blocks: decode_id_set(
                    object
                        .get("blocks")
                        .ok_or("matching_blocks without blocks")?,
                    "minecraft:block",
                )?,
            },
            "minecraft:matching_fluids" => Self::MatchingFluids {
                offset,
                fluids: decode_id_set(
                    object
                        .get("fluids")
                        .ok_or("matching_fluids without fluids")?,
                    "minecraft:fluid",
                )?,
            },
            "minecraft:unobstructed" => Self::Unobstructed { offset },
            other => return Err(format!("unsupported block predicate {other}")),
        })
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
    /// The game event raised per placed block (game events are not modelled).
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
    /// `play_sound`.
    PlaySound(SoundEffect),
    /// `spawn_particles`: no particle of it is modelled (the soul particles of Soul Speed).
    SpawnParticles,
    /// `run_function` and `summon_entity`: no-ops in M10 (known difference).
    NoOp(String),
    /// Decoded for M10b and not applied: `explode`, `apply_impulse`, `apply_mob_effect`,
    /// `apply_exhaustion`, `replace_block`, `set_block_properties`.
    Deferred(String),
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
            "minecraft:spawn_particles" => Self::SpawnParticles,
            "minecraft:run_function" | "minecraft:summon_entity" => Self::NoOp(ty.to_owned()),
            "minecraft:explode"
            | "minecraft:apply_impulse"
            | "minecraft:apply_mob_effect"
            | "minecraft:apply_exhaustion"
            | "minecraft:replace_block"
            | "minecraft:set_block_properties" => Self::Deferred(ty.to_owned()),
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
