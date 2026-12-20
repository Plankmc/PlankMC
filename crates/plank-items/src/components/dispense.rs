//! The 26.4 `dispense_behavior` component: a holder of a list of dispense behaviors.
//!
//! The persistent codec is the registry-file codec over the `minecraft:dispense_behavior`
//! registry with the list of typed behaviors as its direct form: a string names a registry
//! entry (usually one of the built-in lists), anything else is the inline list itself. Each
//! inline entry is a map dispatched on its `type` field over the
//! `minecraft:dispense_behavior_type` registry; most types carry no fields, `shoot_projectile`
//! carries an offset, a scale, an uncertainty and a power plus an optional sound, and
//! `transform_block` carries a block transformer reference. The component has no stream codec
//! of its own, so it travels as the network NBT of this persistent form (handled by the
//! component's NBT-on-wire path, not here).
//!
//! Plank dispenses with its built-in behavior table, so this codec only has to carry the
//! values faithfully; executing an inline list is not modelled.

use crate::codec::{Codec, Error, MapReader, MapWriter, Result, check_float, sized_list};
use crate::components::records::SoundHolder;
use crate::ops::Ops;
use crate::record;
use crate::registry::{
    BlockTransformers, DispenseBehaviors, Holder, LegacyDirect, Ref, RegistryKind,
};

/// `minecraft:dispense_behavior_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DispenseBehaviorTypes;

impl RegistryKind for DispenseBehaviorTypes {
    const NAME: &'static str = "minecraft:dispense_behavior_type";
}

/// `minecraft:float_provider_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FloatProviderTypes;

impl RegistryKind for FloatProviderTypes {
    const NAME: &'static str = "minecraft:float_provider_type";
}

/// The component value: a reference into `minecraft:dispense_behavior`, or the inline list.
pub type DispenseBehaviorHolder = Holder<DispenseBehaviors, Vec<DispenseBehavior>>;

impl LegacyDirect for Vec<DispenseBehavior> {}

/// A dispense behavior type without fields (vanilla's unit map codecs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DispenseBehaviorKind {
    /// `minecraft:brush_armadillo`.
    BrushArmadillo,
    /// `minecraft:charge_respawn_anchor`.
    ChargeRespawnAnchor,
    /// `minecraft:convert_to_mud`.
    ConvertToMud,
    /// `minecraft:drop_item`.
    DropItem,
    /// `minecraft:empty_bucket`.
    EmptyBucket,
    /// `minecraft:equip`.
    Equip,
    /// `minecraft:equip_chest`.
    EquipChest,
    /// `minecraft:equip_sulfur_cube`.
    EquipSulfurCube,
    /// `minecraft:fill_bottle`.
    FillBottle,
    /// `minecraft:fill_bucket`.
    FillBucket,
    /// `minecraft:grow_plant`.
    GrowPlant,
    /// `minecraft:ignite`.
    Ignite,
    /// `minecraft:insert_into_container`.
    InsertIntoContainer,
    /// `minecraft:place_armor_stand`.
    PlaceArmorStand,
    /// `minecraft:place_boat`.
    PlaceBoat,
    /// `minecraft:place_block`.
    PlaceBlock,
    /// `minecraft:place_minecart`.
    PlaceMinecart,
    /// `minecraft:shear`.
    Shear,
    /// `minecraft:spawn_golem_from_carved_pumpkin`.
    SpawnGolemFromCarvedPumpkin,
    /// `minecraft:spawn_mob`.
    SpawnMob,
    /// `minecraft:spawn_tnt`.
    SpawnTnt,
    /// `minecraft:spawn_wither_from_wither_skeleton_skull`.
    SpawnWitherFromWitherSkeletonSkull,
}

impl DispenseBehaviorKind {
    /// The type identifier.
    pub const fn name(self) -> &'static str {
        match self {
            Self::BrushArmadillo => "minecraft:brush_armadillo",
            Self::ChargeRespawnAnchor => "minecraft:charge_respawn_anchor",
            Self::ConvertToMud => "minecraft:convert_to_mud",
            Self::DropItem => "minecraft:drop_item",
            Self::EmptyBucket => "minecraft:empty_bucket",
            Self::Equip => "minecraft:equip",
            Self::EquipChest => "minecraft:equip_chest",
            Self::EquipSulfurCube => "minecraft:equip_sulfur_cube",
            Self::FillBottle => "minecraft:fill_bottle",
            Self::FillBucket => "minecraft:fill_bucket",
            Self::GrowPlant => "minecraft:grow_plant",
            Self::Ignite => "minecraft:ignite",
            Self::InsertIntoContainer => "minecraft:insert_into_container",
            Self::PlaceArmorStand => "minecraft:place_armor_stand",
            Self::PlaceBoat => "minecraft:place_boat",
            Self::PlaceBlock => "minecraft:place_block",
            Self::PlaceMinecart => "minecraft:place_minecart",
            Self::Shear => "minecraft:shear",
            Self::SpawnGolemFromCarvedPumpkin => "minecraft:spawn_golem_from_carved_pumpkin",
            Self::SpawnMob => "minecraft:spawn_mob",
            Self::SpawnTnt => "minecraft:spawn_tnt",
            Self::SpawnWitherFromWitherSkeletonSkull => {
                "minecraft:spawn_wither_from_wither_skeleton_skull"
            }
        }
    }
}

/// One inline dispense behavior (vanilla `DispenseBehavior`, dispatched on `type`).
#[derive(Debug, Clone, PartialEq)]
pub enum DispenseBehavior {
    /// A behavior without fields.
    Unit(DispenseBehaviorKind),
    /// `minecraft:shoot_projectile`.
    ShootProjectile {
        /// The launch offset from the dispenser face.
        offset: [f64; 3],
        /// The offset scale.
        scale: f64,
        /// The launch uncertainty (`0..=128`).
        uncertainty: f32,
        /// The launch power (`0..=128`).
        power: f32,
        /// The success sound, when the behavior configures one.
        sound: Option<DispenseSound>,
    },
    /// `minecraft:transform_block`.
    TransformBlock {
        /// The block transformer to run.
        transformer: Ref<BlockTransformers>,
    },
}

impl DispenseBehavior {
    /// The type identifier.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unit(kind) => kind.name(),
            Self::ShootProjectile { .. } => "minecraft:shoot_projectile",
            Self::TransformBlock { .. } => "minecraft:transform_block",
        }
    }

    fn type_ref(&self) -> Result<Ref<DispenseBehaviorTypes>> {
        Ref::from_name(self.name())
            .ok_or_else(|| Error::invalid(format!("unknown dispense behavior {}", self.name())))
    }

    fn check(&self) -> Result<()> {
        match self {
            Self::ShootProjectile {
                uncertainty, power, ..
            } => {
                check_float(*uncertainty, 0.0, 128.0).map_err(|e| e.at("uncertainty"))?;
                check_float(*power, 0.0, 128.0).map_err(|e| e.at("power"))
            }
            Self::Unit(_) | Self::TransformBlock { .. } => Ok(()),
        }
    }
}

impl Codec for DispenseBehavior {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        self.check()?;
        let mut w = MapWriter::new(ops);
        w.req("type", &self.type_ref()?)?;
        match self {
            Self::Unit(_) => {}
            Self::ShootProjectile {
                offset,
                scale,
                uncertainty,
                power,
                sound,
            } => {
                w.req("offset", &ShootOffset(*offset))?;
                w.req("scale", scale)?;
                w.req("uncertainty", uncertainty)?;
                w.req("power", power)?;
                w.opt("sound", sound)?;
            }
            Self::TransformBlock { transformer } => {
                w.req("transformer", transformer)?;
            }
        }
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let kind: Ref<DispenseBehaviorTypes> = r.req("type")?;
        let behavior = match kind.name() {
            "minecraft:shoot_projectile" => Self::ShootProjectile {
                offset: r.req::<ShootOffset>("offset")?.0,
                scale: r.req("scale")?,
                uncertainty: r.req("uncertainty")?,
                power: r.req("power")?,
                sound: r.opt("sound")?,
            },
            "minecraft:transform_block" => Self::TransformBlock {
                transformer: r.req("transformer")?,
            },
            "minecraft:brush_armadillo" => Self::Unit(DispenseBehaviorKind::BrushArmadillo),
            "minecraft:charge_respawn_anchor" => {
                Self::Unit(DispenseBehaviorKind::ChargeRespawnAnchor)
            }
            "minecraft:convert_to_mud" => Self::Unit(DispenseBehaviorKind::ConvertToMud),
            "minecraft:drop_item" => Self::Unit(DispenseBehaviorKind::DropItem),
            "minecraft:empty_bucket" => Self::Unit(DispenseBehaviorKind::EmptyBucket),
            "minecraft:equip" => Self::Unit(DispenseBehaviorKind::Equip),
            "minecraft:equip_chest" => Self::Unit(DispenseBehaviorKind::EquipChest),
            "minecraft:equip_sulfur_cube" => Self::Unit(DispenseBehaviorKind::EquipSulfurCube),
            "minecraft:fill_bottle" => Self::Unit(DispenseBehaviorKind::FillBottle),
            "minecraft:fill_bucket" => Self::Unit(DispenseBehaviorKind::FillBucket),
            "minecraft:grow_plant" => Self::Unit(DispenseBehaviorKind::GrowPlant),
            "minecraft:ignite" => Self::Unit(DispenseBehaviorKind::Ignite),
            "minecraft:insert_into_container" => {
                Self::Unit(DispenseBehaviorKind::InsertIntoContainer)
            }
            "minecraft:place_armor_stand" => Self::Unit(DispenseBehaviorKind::PlaceArmorStand),
            "minecraft:place_boat" => Self::Unit(DispenseBehaviorKind::PlaceBoat),
            "minecraft:place_block" => Self::Unit(DispenseBehaviorKind::PlaceBlock),
            "minecraft:place_minecart" => Self::Unit(DispenseBehaviorKind::PlaceMinecart),
            "minecraft:shear" => Self::Unit(DispenseBehaviorKind::Shear),
            "minecraft:spawn_golem_from_carved_pumpkin" => {
                Self::Unit(DispenseBehaviorKind::SpawnGolemFromCarvedPumpkin)
            }
            "minecraft:spawn_mob" => Self::Unit(DispenseBehaviorKind::SpawnMob),
            "minecraft:spawn_tnt" => Self::Unit(DispenseBehaviorKind::SpawnTnt),
            "minecraft:spawn_wither_from_wither_skeleton_skull" => {
                Self::Unit(DispenseBehaviorKind::SpawnWitherFromWitherSkeletonSkull)
            }
            other => {
                return Err(Error::invalid(format!("unknown dispense behavior {other}")));
            }
        };
        behavior.check()?;
        Ok(behavior)
    }
}

/// A `Vec3`: exactly three doubles (vanilla `Vec3.CODEC`, fixed-size list).
#[derive(Debug, Clone, Copy, PartialEq)]
struct ShootOffset([f64; 3]);

impl Codec for ShootOffset {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        self.0.to_vec().encode(ops)
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let items = sized_list(ops, value, 3, 3)?;
        let offset: [f64; 3] = items
            .try_into()
            .map_err(|_| Error::invalid("expected exactly three doubles"))?;
        Ok(Self(offset))
    }
}

record! {
    /// The success sound of a `shoot_projectile` behavior: a sound holder and the
    /// volume and pitch sampled for each shot.
    pub struct DispenseSound {
        /// The sound played.
        pub sound: SoundHolder => req "sound",
        /// The volume provider.
        pub volume: FloatProvider => req "volume",
        /// The pitch provider.
        pub pitch: FloatProvider => req "pitch",
    }
}

/// A float provider (vanilla `FloatProviders.CODEC`): a bare float is a constant
/// provider; any other provider is a map dispatched on its `type` field. Encoding
/// follows the same either: constants are written as the bare float.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FloatProvider {
    /// `minecraft:constant` (written as a bare float).
    Constant(f32),
    /// `minecraft:uniform`.
    Uniform {
        /// The minimum (inclusive).
        min_inclusive: f32,
        /// The maximum (exclusive).
        max_exclusive: f32,
    },
    /// `minecraft:clamped_normal`.
    ClampedNormal {
        /// The mean.
        mean: f32,
        /// The standard deviation.
        deviation: f32,
        /// The minimum of the clamp.
        min: f32,
        /// The maximum of the clamp.
        max: f32,
    },
    /// `minecraft:trapezoid`.
    Trapezoid {
        /// The minimum.
        min: f32,
        /// The maximum.
        max: f32,
        /// The plateau width (at most the span).
        plateau: f32,
    },
}

impl FloatProvider {
    fn name(self) -> &'static str {
        match self {
            Self::Constant(_) => "minecraft:constant",
            Self::Uniform { .. } => "minecraft:uniform",
            Self::ClampedNormal { .. } => "minecraft:clamped_normal",
            Self::Trapezoid { .. } => "minecraft:trapezoid",
        }
    }

    fn type_ref(self) -> Result<Ref<FloatProviderTypes>> {
        Ref::from_name(self.name())
            .ok_or_else(|| Error::invalid(format!("unknown float provider {}", self.name())))
    }

    fn check(self) -> Result<()> {
        match self {
            Self::Constant(_) => Ok(()),
            Self::Uniform {
                min_inclusive,
                max_exclusive,
            } => {
                if max_exclusive <= min_inclusive {
                    Err(Error::invalid(format!(
                        "Max must be larger than min, min: {min_inclusive}, max: {max_exclusive}"
                    )))
                } else {
                    Ok(())
                }
            }
            Self::ClampedNormal { min, max, .. } => {
                if max < min {
                    Err(Error::invalid(format!(
                        "Max must be larger than min: [{min}, {max}]"
                    )))
                } else {
                    Ok(())
                }
            }
            Self::Trapezoid { min, max, plateau } => {
                if max < min {
                    Err(Error::invalid(format!(
                        "Max must be larger than min: [{min}, {max}]"
                    )))
                } else if plateau > max - min {
                    Err(Error::invalid(format!(
                        "Plateau can at most be the full span: [{min}, {max}]"
                    )))
                } else {
                    Ok(())
                }
            }
        }
    }
}

impl Codec for FloatProvider {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        self.check()?;
        match self {
            Self::Constant(value) => Ok(ops.create_float(*value)),
            Self::Uniform {
                min_inclusive,
                max_exclusive,
            } => {
                let mut w = MapWriter::new(ops);
                w.req("type", &self.type_ref()?)?;
                w.req("min_inclusive", min_inclusive)?;
                w.req("max_exclusive", max_exclusive)?;
                Ok(w.finish())
            }
            Self::ClampedNormal {
                mean,
                deviation,
                min,
                max,
            } => {
                let mut w = MapWriter::new(ops);
                w.req("type", &self.type_ref()?)?;
                w.req("mean", mean)?;
                w.req("deviation", deviation)?;
                w.req("min", min)?;
                w.req("max", max)?;
                Ok(w.finish())
            }
            Self::Trapezoid { min, max, plateau } => {
                let mut w = MapWriter::new(ops);
                w.req("type", &self.type_ref()?)?;
                w.req("min", min)?;
                w.req("max", max)?;
                w.req("plateau", plateau)?;
                Ok(w.finish())
            }
        }
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        if let Ok(value) = f32::decode(ops, value) {
            return Ok(Self::Constant(value));
        }
        let r = MapReader::new(ops, value)?;
        let kind: Ref<FloatProviderTypes> = r.req("type")?;
        let provider = match kind.name() {
            "minecraft:constant" => Self::Constant(r.req("value")?),
            "minecraft:uniform" => Self::Uniform {
                min_inclusive: r.req("min_inclusive")?,
                max_exclusive: r.req("max_exclusive")?,
            },
            "minecraft:clamped_normal" => Self::ClampedNormal {
                mean: r.req("mean")?,
                deviation: r.req("deviation")?,
                min: r.req("min")?,
                max: r.req("max")?,
            },
            "minecraft:trapezoid" => Self::Trapezoid {
                min: r.req("min")?,
                max: r.req("max")?,
                plateau: r.req("plateau")?,
            },
            other => {
                return Err(Error::invalid(format!("unknown float provider {other}")));
            }
        };
        provider.check()?;
        Ok(provider)
    }
}
